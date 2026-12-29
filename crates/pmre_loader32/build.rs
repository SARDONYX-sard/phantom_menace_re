use std::{env, fs, path::PathBuf};

use image::codecs::ico::{IcoEncoder, IcoFrame};

// Both the blade and the hilt lie on the diagonal v = 1 - u.
fn sample(u: f64, v: f64) -> Option<[f64; 3]> {
    let corner = |x: f64| ((x - 0.5).abs() - 0.3).max(0.0);
    if corner(u).hypot(corner(v)) > 0.2 {
        return None;
    }
    let distance = |start: f64, end: f64| {
        let x = ((u + 1.0 - v) * 0.5).clamp(start, end);
        (u - x).hypot(v - (1.0 - x))
    };
    let hilt = distance(0.18, 0.30);
    if hilt < 0.03 {
        let shade = 0.55 + 0.25 * (1.0 - hilt / 0.03);
        return Some([shade, shade, shade * 1.05]);
    }
    let d = distance(0.30, 0.80);
    let glow = (-(d / 0.055).powi(2)).exp();
    let core = (1.0 - (d - 0.018) / 0.01).clamp(0.0, 1.0);
    let channel = |bg, light| (bg * (1.0 - glow) + light * glow) * (1.0 - core) + core;
    Some([
        channel(0.04 + 0.05 * v, 0.25),
        channel(0.06 + 0.06 * v, 0.65),
        channel(0.13 + 0.12 * v, 1.0),
    ])
}

// Average a 4x4 grid per pixel, keeping alpha separate for the rounded corners.
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
fn render(size: u32) -> Vec<u8> {
    let coord = |p: u32, sub: u32| (f64::from(p) + (f64::from(sub) + 0.5) / 4.0) / f64::from(size);
    image::RgbaImage::from_fn(size, size, |x, y| {
        let mut rgb = [0.0; 3];
        let mut count = 0u8;
        for sy in 0..4 {
            for sx in 0..4 {
                if let Some(color) = sample(coord(x, sx), coord(y, sy)) {
                    for (sum, value) in rgb.iter_mut().zip(color) {
                        *sum += value;
                    }
                    count += 1;
                }
            }
        }
        let [r, g, b] = rgb.map(|c| (c / f64::from(count.max(1)) * 255.0) as u8);
        image::Rgba([r, g, b, (u16::from(count) * 255 / 16) as u8])
    })
    .into_raw()
}

fn resources() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon = out.join("icon.ico");
    let mut frames = Vec::new();
    for size in [16, 24, 32, 48, 64, 256] {
        let rgba = render(size);
        if size == 64 {
            fs::write(out.join("icon_64.rgba"), &rgba)?;
        }
        frames.push(IcoFrame::as_png(
            &rgba,
            size,
            size,
            image::ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(fs::File::create(&icon)?).encode_images(&frames)?;
    winresource::WindowsResource::new()
        .set_icon(icon.to_str().unwrap())
        .set_language(0x0409)
        .set(
            "FileDescription",
            "phantom_menace_re: runs the 1999 PC game from its disc image",
        )
        .set("ProductName", "phantom_menace_re")
        .set("OriginalFilename", "phantom_menace_re.exe")
        .compile()?;
    Ok(())
}

// Generate a typed message for every leaf. Only the path determines its
// Rust name, so editing English never changes the call sites.
fn messages() {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write;
    fn collect(value: &serde_json::Value, path: &str, out: &mut BTreeMap<String, String>) {
        match value {
            serde_json::Value::Object(map) if !map.is_empty() => {
                for (name, child) in map {
                    assert!(
                        name.starts_with(|c: char| c.is_ascii_lowercase())
                            && name
                                .bytes()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'),
                        "invalid locale key {path}.{name}"
                    );
                    let id = if path.is_empty() {
                        name.clone()
                    } else {
                        format!("{path}.{name}")
                    };
                    collect(child, &id, out);
                }
            }
            serde_json::Value::String(text) if !path.is_empty() => {
                out.insert(path.to_owned(), text.clone());
            }
            _ => panic!("expected a message or group at {path}"),
        }
    }
    let load = |path: &str| {
        println!("cargo:rerun-if-changed={path}");
        let mut map = BTreeMap::new();
        let tree =
            serde_json::from_slice(&fs::read(path).expect("read locale")).expect("parse locale");
        collect(&tree, "", &mut map);
        map
    };
    let en = load("locales/en.json");
    let mut names = BTreeSet::new();
    let mut variants = String::new();
    let mut all = String::new();
    let mut values = String::new();
    for (id, english) in &en {
        let name: String = id
            .split(['.', '_'])
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut part = s.to_owned();
                part[..1].make_ascii_uppercase();
                part
            })
            .collect();
        assert!(
            names.insert(name.clone()),
            "duplicate message variant {name}"
        );
        writeln!(variants, "{name},").unwrap();
        writeln!(all, "Self::{name},").unwrap();
        writeln!(values, "({id:?},{english:?}),").unwrap();
    }
    let generated = format!(
        r#"
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Msg {{ {variants} }}
        const MESSAGES: &[(&str,&str)] = &[{values}];
        impl Msg {{
            pub const ALL:&[Self]=&[{all}];
            pub fn id(self)->&'static str {{ MESSAGES[self as usize].0 }}
            pub fn english(self)->&'static str {{ MESSAGES[self as usize].1 }}
        }}
    "#
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("messages.rs"), generated).expect("write message enum");
}

fn main() {
    messages();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "windows" {
        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed=Cargo.toml");
        resources().expect("failed to generate Windows resources");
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
