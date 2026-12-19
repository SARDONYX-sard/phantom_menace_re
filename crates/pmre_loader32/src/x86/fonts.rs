//! The Japanese system font (`SYSFONT.SPR`, `.GCF`, `.NDX`).
//!
//! The original installer generated these files with `Install\Fontmake.dll`
//! (`LECFontMake`), which renders the characters listed in
//! `Install\fonts.bin` with an installed Japanese Windows font through GDI.
//! The loader runs the same DLL from the disc, writing into its cache
//! directory; the files are made once and reused.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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
/// The largest height Fontmake can make: it packs the characters onto at
/// most ten 256x256 pages, which 24 px overflows.
pub const MAX_HEIGHT: u32 = 20;

/// The characters to make: the disc's list (`Install\fonts.bin`, sorted
/// two-byte Shift-JIS codes) or one with the characters edited game text
/// adds, kept as `fontlist-<tag>.bin` in the cache.
struct CharList {
    /// Empty for the disc's list, else `-` and a hash of the list.
    tag: String,
    /// The extended list on the host.
    file: Option<PathBuf>,
}

static CHAR_LIST: std::sync::OnceLock<CharList> = std::sync::OnceLock::new();

fn tag() -> &'static str {
    CHAR_LIST.get().map_or("", |l| l.tag.as_str())
}

/// FNV-1a, to name a character list.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h: u64, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Makes the fonts with `extra` Shift-JIS codes besides the disc's list
/// `original`. Once, before any font is made or activated.
pub fn add_characters(cache: &Path, original: &[u8], extra: &[u16]) -> Result<usize, String> {
    let mut codes: Vec<u16> = original
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let before = codes.len();
    codes.extend_from_slice(extra);
    codes.sort_unstable();
    codes.dedup();
    let added = codes.len().saturating_sub(before);
    if added == 0 {
        return Ok(0);
    }
    let bytes: Vec<u8> = codes.iter().flat_map(|c| c.to_le_bytes()).collect();
    use_list(cache, &bytes)?;
    Ok(added)
}

/// Uses the character list `bytes` (the `--make-font` process gets it as
/// a file from the game process).
pub fn use_list(cache: &Path, bytes: &[u8]) -> Result<(), String> {
    let tag = format!("-{:08x}", hash(bytes) & 0xffff_ffff);
    let file = cache.join(format!("fontlist{tag}.bin"));
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    if std::fs::read(&file).ok().as_deref() != Some(bytes) {
        std::fs::write(&file, bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    let _ = CHAR_LIST.set(CharList {
        tag,
        file: Some(file),
    });
    Ok(())
}

/// The extended character list file, if one is in use.
pub fn list_file() -> Option<&'static Path> {
    CHAR_LIST.get().and_then(|l| l.file.as_deref())
}

/// Cache file of one font height (and character list): the installer's
/// size and list keep its old name.
fn cache_file(cache: &Path, height: u32, ext: &str) -> PathBuf {
    let ext = ext.to_ascii_lowercase();
    let tag = tag();
    if height == ORIGINAL_HEIGHT {
        cache.join(format!("sysfont{tag}.{ext}"))
    } else {
        cache.join(format!("sysfont{height}{tag}.{ext}"))
    }
}

/// Maps `V:\TPM\SYSFONT.*` to the cache files of one height, for
/// Fontmake to write them (the `--make-font` process), and the extended
/// character list if there is one.
pub fn mount_for_making(vfs: &mut Vfs, cache: &Path, height: u32) {
    if let Some(list) = list_file() {
        vfs.mount_host(&format!("{INSTALL_ROOT}\\FONTLIST.BIN"), list.to_path_buf());
    }
    for ext in EXTENSIONS {
        vfs.mount_host(
            &format!("{INSTALL_ROOT}\\SYSFONT.{ext}"),
            cache_file(cache, height, ext),
        );
    }
}

/// The game's font files: a copy of one height's, replaced to change the
/// text size while the game runs.
fn active_file(cache: &Path, ext: &str) -> PathBuf {
    cache
        .join("active")
        .join(format!("sysfont.{}", ext.to_ascii_lowercase()))
}

static CACHE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Maps `V:\TPM\SYSFONT.*` to the active font files (the game process).
pub fn mount(vfs: &mut Vfs, cache: &Path) {
    let _ = CACHE.set(cache.to_path_buf());
    for ext in EXTENSIONS {
        vfs.mount_host(
            &format!("{INSTALL_ROOT}\\SYSFONT.{ext}"),
            active_file(cache, ext),
        );
    }
}

/// Whether the cache has every file of `height`.
pub fn complete(cache: &Path, height: u32) -> bool {
    EXTENSIONS
        .iter()
        .all(|ext| std::fs::metadata(cache_file(cache, height, ext)).is_ok_and(|m| m.len() > 0))
}

/// Makes `height` the game's font files.
pub fn activate(cache: &Path, height: u32) -> Result<(), String> {
    let dir = cache.join("active");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ext in EXTENSIONS {
        let to = active_file(cache, ext);
        std::fs::copy(cache_file(cache, height, ext), &to)
            .map_err(|e| format!("{}: {e}", to.display()))?;
    }
    log!("system font: {height} px active");
    Ok(())
}

/// The font files of `height` at game start: made by a `--make-font`
/// process when missing, the original size if that fails.
pub fn prepare(cache: &Path, height: u32) {
    let height = if complete(cache, height) {
        height
    } else {
        match super::make_font_in_child(height) {
            Ok(()) => height,
            Err(e) => {
                log!("system font: {height} px: {e}");
                ORIGINAL_HEIGHT
            }
        }
    };
    if height == ORIGINAL_HEIGHT
        && !complete(cache, height)
        && let Err(e) = super::make_font_in_child(height)
    {
        log!("system font: {e}");
    }
    if let Err(e) = activate(cache, height) {
        log!("system font: {e}");
    }
    APPLIED.store(height, Ordering::Relaxed);
}

/// Text size changes while the game runs: the size asked for (0: none),
/// the size the game shows, and what the window reports.
static PENDING: AtomicU32 = AtomicU32::new(0);
static APPLIED: AtomicU32 = AtomicU32::new(0);
static STATUS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn set_status(text: String) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

/// A line for the settings window about the last text size change.
pub fn status() -> String {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The size the game shows now (0 before the game starts).
pub fn applied() -> u32 {
    APPLIED.load(Ordering::Relaxed)
}

/// Asks for text of `height` while the game runs: the files are made in
/// the background if needed, then the game thread switches at its next
/// frame. Window thread.
pub fn request(height: u32) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let Some(cache) = CACHE.get() else {
        return;
    };
    if complete(cache, height) {
        PENDING.store(height, Ordering::Relaxed);
        return;
    }
    if BUSY.swap(true, Ordering::Relaxed) {
        set_status("Still making another size; choose again when it is done.".into());
        return;
    }
    set_status(format!(
        "Making {height} px characters (about half a minute)..."
    ));
    let spawned = std::thread::Builder::new()
        .name("fontmake".into())
        .spawn(move || {
            match super::make_font_in_child(height) {
                Ok(()) => {
                    set_status(String::new());
                    PENDING.store(height, Ordering::Relaxed);
                }
                Err(e) => {
                    log!("system font: {height} px: {e}");
                    set_status(format!("{height} px could not be made: {e}"));
                }
            }
            BUSY.store(false, Ordering::Relaxed);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Relaxed);
    }
}

/// Switches the game to a requested text size. Game thread, between frames.
pub fn apply_pending() {
    let height = PENDING.swap(0, Ordering::Relaxed);
    if height == 0 || height == APPLIED.load(Ordering::Relaxed) {
        return;
    }
    let Some(cache) = CACHE.get() else {
        return;
    };
    if let Err(e) = activate(cache, height) {
        log!("system font: {e}");
        set_status(format!("{height} px: {e}"));
        return;
    }
    match super::tweaks::reload_fonts() {
        Ok(count) => {
            log!("system font: reopened {count} fonts at {height} px");
            APPLIED.store(height, Ordering::Relaxed);
        }
        Err(e) => {
            log!("system font: reopening: {e}");
            set_status(format!("Could not switch the text size: {e}"));
        }
    }
}

/// Generates the font files unless the cache already has them. Must run
/// after [`super::state::init`], on the game thread.
pub fn ensure(cache: &Path, height: u32) -> Result<(), String> {
    if complete(cache, height) {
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
    let list = if list_file().is_some() {
        format!("{INSTALL_ROOT}\\FONTLIST.BIN\0")
    } else {
        format!("{CD_ROOT}\\Install\\fonts.bin\0")
    };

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
