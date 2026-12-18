fn main() {
    println!("cargo:rustc-check-cfg=cfg(frameview_sdk)");
    println!("cargo:rerun-if-env-changed=R2OC_EDITION");
    println!("cargo:rerun-if-env-changed=FRAMEVIEW_SDK");
    println!("cargo:rerun-if-changed=native/frameview.cpp");
    let edition = std::env::var("R2OC_EDITION").unwrap_or_else(|_| "auto".into());
    assert!(
        matches!(edition.as_str(), "full" | "lite" | "auto"),
        "Set R2OC_EDITION to full, lite or auto"
    );
    let mut live = false;
    if edition != "lite" && std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        let sdk = std::env::var_os("FRAMEVIEW_SDK")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(
                    r"C:\Program Files\NVIDIA Corporation\FrameViewSDK\SDK\Public_Release",
                )
            });
        if sdk.join("FvSDK.h").is_file() && sdk.join("FvSDK_x64.lib").is_file() {
            println!("cargo:rerun-if-changed={}", sdk.display());
            cc::Build::new()
                .cpp(true)
                .file("native/frameview.cpp")
                .include(&sdk)
                .compile("frameview_bridge");
            println!("cargo:rustc-link-search=native={}", sdk.display());
            println!("cargo:rustc-link-lib=static=FvSDK_x64");
            println!("cargo:rustc-cfg=frameview_sdk");
            live = true;
        }
    }
    assert!(
        live || edition != "full",
        "Full requires x86_64-pc-windows-msvc and the FrameView SDK. Set FRAMEVIEW_SDK to the directory containing FvSDK.h and FvSDK_x64.lib."
    );
    let label = if live { "Full" } else { "Lite" };
    println!("cargo:rustc-env=R2OC_LABEL={label}");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Hybrid-graphics machines pick the GPU for a process by looking for
        // these two exports in the exe (NVIDIA Optimus and AMD PowerXpress).
        // Without them the window can land on the integrated part, and on one
        // machine that meant the GUI died inside AMD's OpenGL driver before
        // main() ran -- no window, no log, nothing to report (#32, #23).
        println!("cargo:rustc-link-arg-bins=/EXPORT:NvOptimusEnablement,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:AmdPowerXpressRequestHighPerformance,DATA");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Reflex2OneClick");
        res.set(
            "FileDescription",
            &format!("Reflex2OneClick {label} - Frame Warp setup for DirectX 12 games"),
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {e}");
        }
    }
}
