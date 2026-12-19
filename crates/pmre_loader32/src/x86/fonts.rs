//! The Japanese system font (`SYSFONT.SPR`, `.GCF`, `.NDX`).
//!
//! The original installer generated these files with `Install\Fontmake.dll`
//! (`LECFontMake`), which renders the characters listed in
//! `Install\fonts.bin` with an installed Japanese Windows font through GDI.
//! The loader runs the same DLL from the disc, writing into its cache
//! directory; the files are made once and reused.

use std::path::{Path, PathBuf};

use pmre_pe::ImportName;
use pmre_vfs::{CD_ROOT, INSTALL_ROOT, Vfs};

use super::log::log;
use super::modules;

const EXTENSIONS: [&str; 3] = ["SPR", "GCF", "NDX"];

/// Font face names to try, in order, as the installer passed them
/// (Shift-JIS, separated by 0x01): MS UI Gothic, ＭＳ Ｐゴシック, ＭＳ ゴシック.
const FACES: &[u8] = b"MS UI Gothic\x01\x82l\x82r \x82o\x83S\x83V\x83b\x83N\x01\x82l\x82r \x83S\x83V\x83b\x83N\x01\0";
/// "変換中" ("converting"), the progress caption the installer passed.
const CAPTION: &[u8] = b"\x95\xcf\x8a\xb7\x92\x86\0";

/// The installer's character height in pixels.
pub const ORIGINAL_HEIGHT: u32 = 13;

/// Cache file of one font height: the installer's size keeps its old name.
fn cache_file(cache: &Path, height: u32, ext: &str) -> PathBuf {
    let ext = ext.to_ascii_lowercase();
    if height == ORIGINAL_HEIGHT {
        cache.join(format!("sysfont.{ext}"))
    } else {
        cache.join(format!("sysfont{height}.{ext}"))
    }
}

/// Maps `V:\TPM\SYSFONT.*` to the cache files of the chosen height.
pub fn mount(vfs: &mut Vfs, cache: &Path, height: u32) {
    for ext in EXTENSIONS {
        vfs.mount_host(
            &format!("{INSTALL_ROOT}\\SYSFONT.{ext}"),
            cache_file(cache, height, ext),
        );
    }
}

/// Generates the font files unless the cache already has them. Must run
/// after [`super::state::init`], on the game thread.
pub fn ensure(cache: &Path, height: u32) -> Result<(), String> {
    let complete = EXTENSIONS
        .iter()
        .all(|ext| std::fs::metadata(cache_file(cache, height, ext)).is_ok_and(|m| m.len() > 0));
    if complete {
        log!("system font: using cached files in {}", cache.display());
        return Ok(());
    }
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    log!("system font: generating {height} px characters with Fontmake.dll");

    let dll = format!("{CD_ROOT}\\Install\\Fontmake.dll");
    let base = modules::load(&dll)?;
    let entry = modules::export_address(
        "loader",
        base,
        &ImportName::Name {
            hint: 0,
            name: "LECFontMake".into(),
        },
    )?;
    let out_dir = format!("{INSTALL_ROOT}\\\0");
    let base_name = b"sysfont\0";
    let list = format!("{CD_ROOT}\\Install\\fonts.bin\0");

    type FontMake = unsafe extern "C" fn(
        usize,
        *const u8,
        *const u8,
        *const u8,
        *const u8,
        *const u8,
        u32,
        u32,
        u32,
        u32,
    ) -> u32;
    // SAFETY: LECFontMake's export, cdecl with ten arguments (see the
    // installer script); every string is NUL-terminated and outlives the
    // call.
    let make: FontMake = unsafe { std::mem::transmute(entry as usize) };
    // SAFETY: as above.
    let result = unsafe {
        make(
            0,
            CAPTION.as_ptr(),
            out_dir.as_ptr(),
            base_name.as_ptr(),
            list.as_ptr(),
            FACES.as_ptr(),
            height,
            1,
            128,
            1,
        )
    };
    log!("system font: LECFontMake returned {result}");
    let missing: Vec<&str> = EXTENSIONS
        .iter()
        .copied()
        .filter(|ext| !std::fs::metadata(cache_file(cache, height, ext)).is_ok_and(|m| m.len() > 0))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Fontmake.dll did not write SYSFONT.{}",
            missing.join(", .")
        ))
    }
}
