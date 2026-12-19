fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "windows" {
        // The executable's icon and version information.
        println!("cargo:rerun-if-changed=assets/app.rc");
        println!("cargo:rerun-if-changed=assets/icon.ico");
        if let Err(e) =
            embed_resource::compile("assets/app.rc", embed_resource::NONE).manifest_optional()
        {
            println!("cargo:warning=icon not embedded: {e}");
        }
    }
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if arch == "x86" && env == "msvc" {
        // No /STACK: the game runs on its own thread with a large stack, and
        // a large main-thread stack would be reserved at 0x400000, the
        // game's preferred base.
        // 1999 code may treat addresses as signed; keep everything below 2 GiB.
        println!("cargo:rustc-link-arg-bins=/LARGEADDRESSAWARE:NO");
        // Keep the loader away from WMAIN.EXE's preferred base (0x400000).
        println!("cargo:rustc-link-arg-bins=/BASE:0x30000000");
        // Deterministic layout so the range above stays free at startup.
        println!("cargo:rustc-link-arg-bins=/DYNAMICBASE:NO");
        // No DEP: the game's SEH handlers (_except_handler3 in WMAIN.EXE)
        // live in memory the loader mapped, not in a registered image, and
        // with DEP on Windows rejects them (0xC00001A5), so an exception the
        // game would handle ends the process. 1999 code never expected DEP.
        println!("cargo:rustc-link-arg-bins=/NXCOMPAT:NO");
        // A map file, for turning profiler addresses into function names.
        println!("cargo:rustc-link-arg-bins=/MAP");
    }
}
