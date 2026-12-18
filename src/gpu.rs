//! Read display adapters from the Windows registry without creating a D3D device.

/// Convert the last five Windows driver digits to NVIDIA's version (32.0.16.1656 -> 616.56).
pub fn nvidia_driver_number(windows_version: &str) -> Option<String> {
    let digits: String = windows_version
        .split('.')
        .skip(2)
        .flat_map(str::chars)
        .filter(char::is_ascii_digit)
        .collect();
    if digits.len() < 5 {
        return None;
    }
    let last5 = &digits[digits.len() - 5..];
    Some(format!("{}.{}", &last5[..3], &last5[3..]))
}

#[cfg(windows)]
use crate::library::reg;

#[cfg(windows)]
fn adapter_keys() -> impl Iterator<Item = String> {
    const BASE: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    (0..64).map(|i| format!(r"{BASE}\{i:04}"))
}

#[cfg(windows)]
pub fn nvidia_driver() -> Option<String> {
    adapter_keys().find_map(|sub| {
        let provider = reg::read_sz(reg::HKLM, &sub, "ProviderName")?;
        if !provider.to_ascii_lowercase().contains("nvidia") {
            return None;
        }
        nvidia_driver_number(&reg::read_sz(reg::HKLM, &sub, "DriverVersion")?)
    })
}

#[cfg(not(windows))]
pub fn nvidia_driver() -> Option<String> {
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub name: String,
    pub vendor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Rtx50,
    Rtx40,
    Rtx2030,
    NvidiaNoTensor,
    Amd,
    NotNvidia,
    Unknown,
}
impl Tier {
    pub fn can_run(self) -> bool {
        matches!(self, Tier::Rtx50 | Tier::Rtx40 | Tier::Rtx2030)
    }
}

/// Windows also lists virtual monitors and remote sessions as display adapters.
pub fn is_virtual_adapter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "hyper-v",
        "remote display",
        "basic display",
        "basic render",
        "vmware",
        "virtualbox",
        "parallels",
        "virtio",
        "qxl",
        "citrix",
        "rdp",
        // Virtual monitors: Meta Quest link, IDD/IDDCX drivers of every
        // brand, Parsec, Sunshine, Amyuni and the rest.
        "virtual monitor",
        "virtual display",
        "iddcx",
        "idd device",
        "mridd",
        "luminoncore",
        "parsec",
        "sunshine",
        "amyuni",
        "usb display",
        "displaylink",
    ]
    .iter()
    .any(|v| n.contains(v))
}

fn is_amd_rdna34(lower: &str) -> bool {
    if !lower.contains("radeon") {
        return false;
    }
    if lower.contains("8060s") || lower.contains("8050s") {
        return true;
    }
    let Some(pos) = lower.find("rx ") else {
        return false;
    };
    let digits: String = lower[pos + 3..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    matches!(digits.parse::<u32>(), Ok(7000..=7999 | 9000..=9999))
}

pub fn classify(name: &str) -> Tier {
    let n = name.to_ascii_lowercase();
    // Virtual / remote adapters say nothing about the real GPU (Hyper-V GPU-P,
    // RDP sessions, VMs, safe mode, virtual monitors). Never refuse on those.
    if is_virtual_adapter(&n) {
        return Tier::Unknown;
    }
    if !(n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") || n.contains("quadro"))
    {
        return if is_amd_rdna34(&n) {
            Tier::Amd
        } else {
            Tier::NotNvidia
        };
    }
    if let Some(pos) = n.find("rtx") {
        let digits: String = n[pos + 3..]
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(model) = digits.parse::<u32>() {
            return match model {
                5000..=5999 => Tier::Rtx50,
                4000..=4999 => Tier::Rtx40,
                2000..=3999 => Tier::Rtx2030,
                _ => Tier::Unknown,
            };
        }
        return Tier::Unknown;
    }
    if n.contains("gtx") || n.contains("geforce gt ") || n.contains("geforce mx") {
        return Tier::NvidiaNoTensor;
    }
    Tier::Unknown
}

/// Best GPU for Frame Warp among the installed adapters (an RTX beside an iGPU wins).
pub fn best() -> Option<(Gpu, Tier)> {
    best_of(list())
}

fn best_of(gpus: Vec<Gpu>) -> Option<(Gpu, Tier)> {
    gpus.into_iter()
        .map(|g| {
            let t = classify(&g.name);
            (g, t)
        })
        .min_by_key(|(_, t)| match t {
            Tier::Rtx50 => 0,
            Tier::Rtx40 => 1,
            Tier::Rtx2030 => 2,
            Tier::Amd => 3,
            Tier::Unknown => 4,
            Tier::NvidiaNoTensor => 5,
            Tier::NotNvidia => 6,
        })
}

#[cfg(windows)]
pub fn list() -> Vec<Gpu> {
    adapter_keys()
        .filter_map(|sub| {
            let name = reg::read_sz(reg::HKLM, &sub, "DriverDesc").filter(|s| !s.is_empty())?;
            let vendor = reg::read_sz(reg::HKLM, &sub, "ProviderName").unwrap_or_default();
            Some(Gpu { name, vendor })
        })
        .collect()
}

#[cfg(not(windows))]
pub fn list() -> Vec<Gpu> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_names() {
        assert_eq!(classify("NVIDIA GeForce RTX 4090"), Tier::Rtx40);
        assert_eq!(classify("NVIDIA GeForce RTX 5080"), Tier::Rtx50);
        assert_eq!(classify("NVIDIA GeForce RTX 3090"), Tier::Rtx2030);
        assert_eq!(classify("NVIDIA GeForce RTX 2070 SUPER"), Tier::Rtx2030);
        assert_eq!(classify("NVIDIA GeForce GTX 1080 Ti"), Tier::NvidiaNoTensor);
        assert_eq!(classify("NVIDIA GeForce GT 1010"), Tier::NvidiaNoTensor);
        assert_eq!(classify("AMD Radeon RX 6900 XT"), Tier::NotNvidia);
        assert_eq!(classify("AMD Radeon RX 9070 XT"), Tier::Amd);
        assert_eq!(classify("AMD Radeon RX 7800 XT"), Tier::Amd);
        assert_eq!(classify("AMD Radeon RX 7600M XT"), Tier::Amd);
        assert_eq!(classify("AMD Radeon(TM) 8060S Graphics"), Tier::Amd);
        assert_eq!(classify("AMD Radeon RX 580"), Tier::NotNvidia);
        assert_eq!(classify("AMD Radeon(TM) Graphics"), Tier::NotNvidia);
        assert_eq!(classify("Intel(R) Arc(TM) A770"), Tier::NotNvidia);
        assert_eq!(classify("NVIDIA RTX A6000"), Tier::Unknown);
        assert_eq!(classify("Microsoft Hyper-V Video"), Tier::Unknown);
        assert_eq!(classify("Microsoft Remote Display Adapter"), Tier::Unknown);
    }

    #[test]
    fn best_prefers_rtx_over_igpu() {
        assert_eq!(best_of(Vec::new()), None);
        let gpus = [
            "AMD Radeon(TM) Graphics",
            "Meta Virtual Monitor",
            "NVIDIA GeForce RTX 4090",
            "NVIDIA GeForce RTX 4070",
        ]
        .map(|name| Gpu {
            name: name.into(),
            vendor: String::new(),
        });
        let (gpu, tier) = best_of(gpus.into()).unwrap();
        assert_eq!(tier, Tier::Rtx40);
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 4090");
    }

    #[test]
    fn driver_number_uses_last_five_digits() {
        assert_eq!(
            nvidia_driver_number("32.0.16.1656").as_deref(),
            Some("616.56")
        );
        assert_eq!(nvidia_driver_number("32.0.16"), None);
    }
}
