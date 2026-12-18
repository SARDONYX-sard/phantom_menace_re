fn main() {
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if arch == "x86" && env == "msvc" {
        // The game runs on the loader's main thread.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // 1999 code may treat addresses as signed; keep everything below 2 GiB.
        println!("cargo:rustc-link-arg-bins=/LARGEADDRESSAWARE:NO");
        // Keep the loader away from WMAIN.EXE's preferred base (0x400000).
        println!("cargo:rustc-link-arg-bins=/BASE:0x30000000");
        // Deterministic layout so the range above stays free at startup.
        println!("cargo:rustc-link-arg-bins=/DYNAMICBASE:NO");
    }
}
