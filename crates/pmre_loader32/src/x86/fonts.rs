//! The Japanese system font (`SYSFONT.SPR`, `.GCF`, `.NDX`).
//!
//! The original installer generated these files with `Install\Fontmake.dll`
//! (`LECFontMake`), which renders the characters listed in
//! `Install\fonts.bin` with an installed Japanese Windows font through GDI.
//! The loader runs the same DLL from the disc, writing into its cache
//! directory; the files are made once and reused.

use crate::x86::i18n::Msg;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use pmre_pe::ImportName;
use pmre_vfs::{CD_ROOT, INSTALL_ROOT, Vfs};

use super::i18n::Text;
use super::log::log;
use super::modules;

const EXTENSIONS: [&str; 3] = ["SPR", "GCF", "NDX"];

/// Font face names to try, in order, as the installer passed them
/// (Shift-JIS, separated by 0x01): MS UI Gothic, ＭＳ Ｐゴシック, ＭＳ ゴシック.
const FACES: &[u8] =
    b"MS UI Gothic\x01\x82l\x82r \x82o\x83S\x83V\x83b\x83N\x01\x82l\x82r \x83S\x83V\x83b\x83N\x01";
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

/// A font to make: character height and Windows font face (None: the
/// installer's faces, MS UI Gothic first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Font {
    pub height: u32,
    pub face: Option<String>,
}

impl Font {
    fn describe(&self) -> String {
        match &self.face {
            Some(face) => format!("{} px {face}", self.height),
            None => format!("{} px", self.height),
        }
    }

    /// The faces Fontmake tries, in order (Shift-JIS, 0x01 after each).
    fn faces(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(face) = &self.face {
            out.extend_from_slice(&super::translation::encode(face).0);
            out.push(1);
        }
        out.extend_from_slice(FACES);
        out
    }
}

/// Cache file of one font (and character list): the installer's size,
/// face and list keep its old name.
fn cache_file(cache: &Path, font: &Font, ext: &str) -> PathBuf {
    let ext = ext.to_ascii_lowercase();
    let list = tag();
    let face = font
        .face
        .as_ref()
        .map(|f| format!("-f{:08x}", hash(f.as_bytes()) & 0xffff_ffff))
        .unwrap_or_default();
    let height = if font.height == ORIGINAL_HEIGHT {
        String::new()
    } else {
        font.height.to_string()
    };
    cache.join(format!("sysfont{height}{list}{face}.{ext}"))
}

/// Maps `V:\TPM\SYSFONT.*` to the cache files of one font, for Fontmake
/// to write them (the `--make-font` process), and the extended character
/// list if there is one.
pub fn mount_for_making(vfs: &mut Vfs, cache: &Path, font: &Font) {
    if let Some(list) = list_file() {
        vfs.mount_host(&format!("{INSTALL_ROOT}\\FONTLIST.BIN"), list.to_path_buf());
    }
    for ext in EXTENSIONS {
        vfs.mount_host(
            &format!("{INSTALL_ROOT}\\SYSFONT.{ext}"),
            cache_file(cache, font, ext),
        );
    }
}

/// The game's font files: a copy of one font's, replaced to change the
/// text while the game runs.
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

/// Whether the cache has every file of `font`.
pub fn complete(cache: &Path, font: &Font) -> bool {
    EXTENSIONS
        .iter()
        .all(|ext| std::fs::metadata(cache_file(cache, font, ext)).is_ok_and(|m| m.len() > 0))
}

/// Makes `font` the game's font files.
pub fn activate(cache: &Path, font: &Font) -> Result<(), String> {
    let dir = cache.join("active");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ext in EXTENSIONS {
        let to = active_file(cache, ext);
        std::fs::copy(cache_file(cache, font, ext), &to)
            .map_err(|e| format!("{}: {e}", to.display()))?;
    }
    log!("system font: {} active", font.describe());
    Ok(())
}

/// The font files at game start: made by a `--make-font` process when
/// missing, the installer's font if that fails.
pub fn prepare(cache: &Path, font: Font) {
    let font = if complete(cache, &font) {
        font
    } else {
        match super::make_font_in_child(&font) {
            Ok(()) => font,
            Err(e) => {
                log!("system font: {}: {e}", font.describe());
                Font {
                    height: ORIGINAL_HEIGHT,
                    face: None,
                }
            }
        }
    };
    if !complete(cache, &font)
        && let Err(e) = super::make_font_in_child(&font)
    {
        log!("system font: {e}");
    }
    if let Err(e) = activate(cache, &font) {
        log!("system font: {e}");
    }
    *APPLIED.lock().unwrap_or_else(|e| e.into_inner()) = Some(font);
}

/// Font changes while the game runs: the font asked for, the font the
/// game shows, and what the window reports.
static PENDING: std::sync::Mutex<Option<Font>> = std::sync::Mutex::new(None);
static APPLIED: std::sync::Mutex<Option<Font>> = std::sync::Mutex::new(None);
static STATUS: std::sync::Mutex<Option<Text>> = std::sync::Mutex::new(None);

fn set_status(text: Option<Text>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

fn set_pending(font: Font) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(font);
}

/// A line for the settings window about the last font change.
pub fn status() -> String {
    STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Text::shown)
        .unwrap_or_default()
}

/// Whether the game has started with its fonts.
pub fn started() -> bool {
    APPLIED.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Asks for `font` while the game runs: the files are made in the
/// background if needed, then the game thread switches at its next frame.
/// Window thread.
pub fn request(font: Font) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let Some(cache) = CACHE.get() else {
        return;
    };
    if complete(cache, &font) {
        set_status(None);
        set_pending(font);
        return;
    }
    if BUSY.swap(true, Ordering::Relaxed) {
        set_status(Some(Text::new(Msg::FontBusy, &[])));
        return;
    }
    set_status(Some(Text::new(Msg::FontPreparing, &[&font.describe()])));
    let spawned = std::thread::Builder::new()
        .name("fontmake".into())
        .spawn(move || {
            match super::make_font_in_child(&font) {
                Ok(()) => {
                    set_status(None);
                    set_pending(font);
                }
                Err(e) => {
                    log!("system font: {}: {e}", font.describe());
                    set_status(Some(Text::new(
                        Msg::FontCreateError,
                        &[&font.describe(), &e],
                    )));
                }
            }
            BUSY.store(false, Ordering::Relaxed);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Relaxed);
    }
}

/// Switches the game to a requested font. Game thread, between frames.
pub fn apply_pending() {
    let Some(font) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let mut applied = APPLIED.lock().unwrap_or_else(|e| e.into_inner());
    if applied.as_ref() == Some(&font) {
        return;
    }
    let Some(cache) = CACHE.get() else {
        return;
    };
    if let Err(e) = activate(cache, &font) {
        log!("system font: {e}");
        set_status(Some(Text::new(
            Msg::TranslationError,
            &[&font.describe(), &e],
        )));
        return;
    }
    match super::tweaks::reload_fonts() {
        Ok(count) => {
            log!("system font: reopened {count} fonts as {}", font.describe());
            *applied = Some(font);
        }
        Err(e) => {
            log!("system font: reopening: {e}");
            set_status(Some(Text::new(Msg::FontSwitchError, &[&e])));
        }
    }
}

// Read the face selected by Windows, including user-installed fonts.
// GetFontData(0) begins at the selected face in a TTC. Keep the entire
// collection because its table offsets are relative to the file start.
pub fn subtitle_face(name: &str) -> Option<eframe::egui::FontData> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateFontIndirectW, DeleteDC, DeleteObject, GetFontData, GetTextFaceW,
        LOGFONTW, SHIFTJIS_CHARSET, SelectObject,
    };
    // SAFETY: the DC and font are private to this call. The previous
    // selection is restored before deleting either handle. All buffers
    // are sized for the exact lengths passed to GDI.
    unsafe {
        let mut query: LOGFONTW = std::mem::zeroed();
        query.lfCharSet = SHIFTJIS_CHARSET;
        query.lfHeight = -32;
        if name.is_empty() || name.encode_utf16().count() >= query.lfFaceName.len() {
            return None;
        }
        for (dst, c) in query.lfFaceName.iter_mut().zip(name.encode_utf16()) {
            *dst = c;
        }
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let font = CreateFontIndirectW(&query);
        if font.is_null() {
            DeleteDC(dc);
            return None;
        }
        let previous = SelectObject(dc, font);
        let result = (|| {
            let mut actual = [0u16; 32];
            if previous.is_null() || GetTextFaceW(dc, 32, actual.as_mut_ptr()) == 0 {
                return None;
            }
            let n = actual.iter().position(|&c| c == 0).unwrap_or(actual.len());
            if !String::from_utf16_lossy(&actual[..n]).eq_ignore_ascii_case(name) {
                return None;
            }
            let size = |tag| GetFontData(dc, tag, 0, std::ptr::null_mut(), 0);
            let ttc = u32::from_le_bytes(*b"ttcf");
            let total = size(ttc);
            let single = size(0);
            let (tag, len) = if total == u32::MAX {
                (0, single)
            } else {
                (ttc, total)
            };
            if !(12..=128 * 1024 * 1024).contains(&len) {
                return None;
            }
            let mut bytes = vec![0u8; len as usize];
            if GetFontData(dc, tag, 0, bytes.as_mut_ptr().cast(), len) != len {
                return None;
            }
            let index = if tag == ttc {
                let start = total.checked_sub(single)?;
                let count = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
                let i = bytes
                    .get(12..)?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .take(count as usize)
                    .position(|offset| *offset == start.to_be_bytes())?;
                u32::try_from(i).ok()?
            } else {
                0
            };
            let mut data = eframe::egui::FontData::from_owned(bytes);
            data.index = index;
            Some(data)
        })();
        if !previous.is_null() {
            SelectObject(dc, previous);
        }
        DeleteObject(font);
        DeleteDC(dc);
        result
    }
}

/// Installed font faces with Japanese characters, by name (for the
/// settings window; vertical `@` faces and names without a Shift-JIS form
/// left out).
pub fn installed_faces() -> &'static [String] {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, SHIFTJIS_CHARSET, TEXTMETRICW,
    };
    static FACES_FOUND: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    unsafe extern "system" fn each(
        font: *const LOGFONTW,
        _metrics: *const TEXTMETRICW,
        _kind: u32,
        list: isize,
    ) -> i32 {
        // SAFETY: GDI passes a valid LOGFONTW; `list` is the Vec below.
        unsafe {
            let names = &mut *(list as *mut Vec<String>);
            let raw = &(*font).lfFaceName;
            let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            let name = String::from_utf16_lossy(&raw[..len]);
            if !name.starts_with('@') && !super::translation::encode(&name).1 {
                names.push(name);
            }
        }
        1
    }
    FACES_FOUND.get_or_init(|| {
        let mut names: Vec<String> = Vec::new();
        // SAFETY: a screen DC, released below; the callback only touches
        // `names`, which outlives the call.
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            let mut query: LOGFONTW = std::mem::zeroed();
            query.lfCharSet = SHIFTJIS_CHARSET;
            EnumFontFamiliesExW(
                dc,
                &query,
                Some(each),
                std::ptr::from_mut(&mut names) as isize,
                0,
            );
            ReleaseDC(std::ptr::null_mut(), dc);
        }
        names.sort();
        names.dedup();
        names
    })
}

/// Generates the font files unless the cache already has them. Must run
/// after [`super::state::init`], on the game thread.
pub fn ensure(cache: &Path, font: &Font) -> Result<(), String> {
    let height = font.height;
    if complete(cache, font) {
        log!("system font: using cached files in {}", cache.display());
        return Ok(());
    }
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    log!(
        "system font: generating {} characters with Fontmake.dll",
        font.describe()
    );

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
    let mut faces = font.faces();
    faces.push(0);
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
            faces.as_ptr(),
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
        .filter(|ext| !std::fs::metadata(cache_file(cache, font, ext)).is_ok_and(|m| m.len() > 0))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_collection_face() {
        for name in ["MS UI Gothic", "BIZ UDP明朝 Medium", "Meiryo UI"] {
            if installed_faces().iter().any(|n| n == name) {
                assert!(subtitle_face(name).is_some(), "{name}");
            }
        }
    }
}
