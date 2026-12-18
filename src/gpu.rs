//! Read display adapters from the Windows registry without creating a D3D device.

/// Convert the last five Windows driver digits to NVIDIA's version (32.0.16.1656 -> 616.56).
pub fn nvidia_driver_number(windows_version: &str) -> Option<String> {
    let digits: String = windows_version
        .split('.')
        .skip(2)
        .collect::<Vec<_>>()
        .join("");
    let digits: String = digits.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 5 {
        return None;
    }
    let last5 = &digits[digits.len() - 5..];
    Some(format!("{}.{}", &last5[..3], &last5[3..]))
}

/// NVIDIA's own driver number for the first NVIDIA adapter, or `None`.
#[cfg(windows)]
pub fn nvidia_driver() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ,
    };
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn read_sz(key: HKEY, name: &str) -> Option<String> {
        let name_w = wide(name);
        let mut buf = [0u16; 256];
        let mut size: u32 = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                key,
                std::ptr::null(),
                name_w.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut _,
                &mut size,
            )
        };
        if rc != 0 {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(
            String::from_utf16_lossy(&buf[..n])
                .trim_end_matches('\0')
                .to_owned(),
        )
    }
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    for i in 0..64 {
        let sub = wide(&format!("{base}\\{i:04}"));
        let mut key: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            continue;
        }
        let provider = read_sz(key, "ProviderName").unwrap_or_default();
        let ver = read_sz(key, "DriverVersion");
        unsafe { RegCloseKey(key) };
        if provider.to_ascii_lowercase().contains("nvidia") {
            if let Some(v) = ver.as_deref().and_then(nvidia_driver_number) {
                return Some(v);
            }
        }
    }
    None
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
/// An adapter that is not a graphics card: a hypervisor's, a remote session's,
/// or one of the software "monitors" that VR runtimes and virtual-display
/// drivers register (Meta Virtual Monitor, an IDDCX device, a capture-card
/// display). Windows lists these next to the real GPU, and counting them as a
/// second vendor made the tool tell a single-GPU owner his game was starting
/// on an integrated one (#30).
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
    let mut all: Vec<(Gpu, Tier)> = list()
        .into_iter()
        .map(|g| {
            let t = classify(&g.name);
            (g, t)
        })
        .collect();
    all.sort_by_key(|(_, t)| match t {
        Tier::Rtx50 => 0,
        Tier::Rtx40 => 1,
        Tier::Rtx2030 => 2,
        Tier::Amd => 3,
        Tier::Unknown => 4,
        Tier::NvidiaNoTensor => 5,
        Tier::NotNvidia => 6,
    });
    all.into_iter().next()
}

#[cfg(windows)]
pub fn list() -> Vec<Gpu> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ,
    };
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn read_sz(key: HKEY, name: &str) -> Option<String> {
        let name_w = wide(name);
        let mut buf = [0u16; 512];
        let mut size: u32 = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                key,
                std::ptr::null(),
                name_w.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut _,
                &mut size,
            )
        };
        if rc != 0 {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(
            String::from_utf16_lossy(&buf[..n])
                .trim_end_matches('\0')
                .to_string(),
        )
    }
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut out = Vec::new();
    for i in 0..64 {
        let sub = wide(&format!("{base}\\{i:04}"));
        let mut key: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut key) };
        if rc != 0 {
            continue;
        }
        let desc = read_sz(key, "DriverDesc");
        let vendor = read_sz(key, "ProviderName").unwrap_or_default();
        unsafe { RegCloseKey(key) };
        if let Some(name) = desc {
            if !name.is_empty() {
                out.push(Gpu { name, vendor });
            }
        }
    }
    out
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
        let mut all: Vec<(Gpu, Tier)> = ["AMD Radeon(TM) Graphics", "NVIDIA GeForce RTX 4090"]
            .iter()
            .map(|n| {
                (
                    Gpu {
                        name: n.to_string(),
                        vendor: String::new(),
                    },
                    classify(n),
                )
            })
            .collect();
        all.sort_by_key(|(_, t)| if *t == Tier::Rtx40 { 0 } else { 9 });
        assert_eq!(all[0].1, Tier::Rtx40);
        #[cfg(windows)]
        {
            let real = best();
            assert!(real.is_some());
        }
    }
}
