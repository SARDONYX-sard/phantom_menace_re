//! Editable game text: `translation.json` in the data directory replaces
//! lines of `LOCALIZE.LAB` (spoken lines, place and item names, system
//! messages, credits) when the game starts.
//!
//! The file maps each text file of the archive to its strings by key:
//!
//! ```json
//! { "talk.txt": { "OBM0000": "通商連合の総督はどこだ？" },
//!   "info.txt": { "100": "通商連合バトルシップ" } }
//! ```
//!
//! Export writes every original string to `translation.original.json`
//! (and a starting `translation.json` if there is none). Only strings that
//! differ from the original change anything; keys can be left out.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use pmre_vfs::localize::{self, LabFile};
use pmre_vfs::{CD_ROOT, Vfs};
use windows_sys::Win32::Globalization::{MultiByteToWideChar, WideCharToMultiByte};

use super::i18n::Text;
use super::log::log;

/// Where the archive is on the disc, and where the game opens it.
pub const DISC_PATH: &str = "GAMEDATA/GOBS/LOCALIZE.LAB";
const EDITS: &str = "translation.json";
const ORIGINAL: &str = "translation.original.json";
/// Shift-JIS, the game's text encoding.
const CP932: u32 = 932;

/// The disc's archive, kept for Export.
static ORIGINAL_LAB: OnceLock<Vec<u8>> = OnceLock::new();
static STATUS: Mutex<Option<Text>> = Mutex::new(None);
/// The two-byte Shift-JIS codes the edited text uses.
static EXTRA: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// The two-byte Shift-JIS characters of the edited text (for the font).
pub fn extra_characters() -> Vec<u16> {
    EXTRA.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(text: Option<Text>) {
    if let Some(text) = &text {
        log!("translation: {}", text.english());
    }
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

/// What happened to the text at the last start or export.
pub fn status() -> String {
    STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Text::shown)
        .unwrap_or_default()
}

pub(super) fn decode(bytes: &[u8]) -> String {
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::new();
    };
    if len == 0 {
        return String::new();
    }
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both buffers are valid for the lengths passed.
    let n = unsafe { MultiByteToWideChar(CP932, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), len) };
    wide.truncate(usize::try_from(n).unwrap_or(0));
    String::from_utf16_lossy(&wide)
}

/// Shift-JIS bytes, and whether some character had no Shift-JIS form.
pub fn encode(text: &str) -> (Vec<u8>, bool) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let Ok(len) = i32::try_from(wide.len()) else {
        return (Vec::new(), true);
    };
    if len == 0 {
        return (Vec::new(), false);
    }
    let cap = wide.len().saturating_mul(2);
    let mut out = vec![0u8; cap];
    let mut lossy = 0i32;
    // SAFETY: both buffers are valid for the lengths passed.
    let n = unsafe {
        WideCharToMultiByte(
            CP932,
            0,
            wide.as_ptr(),
            len,
            out.as_mut_ptr(),
            i32::try_from(cap).unwrap_or(i32::MAX),
            std::ptr::null(),
            &mut lossy,
        )
    };
    out.truncate(usize::try_from(n).unwrap_or(0));
    (out, lossy != 0)
}

/// Puts the edits of `data/translation.json` into the disc's archive and
/// serves the result in its place.
pub fn apply(vfs: &mut Vfs, data: &Path, lab: Vec<u8>) {
    let lab = ORIGINAL_LAB.get_or_init(|| lab);
    let path = data.join(EDITS);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            set_status(None);
            return;
        }
        Err(e) => return set_status(Some(Text::new("{}: {}", &[&EDITS, &e]))),
    };
    match edited_lab(lab, &text) {
        Ok((bytes, report)) => {
            if let Some(bytes) = bytes {
                vfs.add_memory_file(
                    &format!("{CD_ROOT}\\{}", DISC_PATH.replace('/', "\\")),
                    Arc::from(bytes),
                );
            }
            set_status(Some(report));
        }
        Err(e) => set_status(Some(Text::new("{}: {}", &[&EDITS, &e]))),
    }
}

/// The archive with the edits in (None when nothing changes), and a
/// report.
fn edited_lab(lab: &[u8], json: &str) -> Result<(Option<Vec<u8>>, Text), String> {
    let edits: BTreeMap<String, BTreeMap<String, String>> =
        serde_json::from_str(json).map_err(|e| e.to_string())?;
    let (version, mut files) = localize::read_lab(lab)?;
    let mut changed = 0usize;
    let mut lossy = Vec::new();
    for file in &mut files {
        let Some(layout) = localize::layout_of(&file.name) else {
            continue;
        };
        let Some(file_edits) = edits
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&file.name))
            .map(|(_, e)| e)
        else {
            continue;
        };
        let mut codes = EXTRA.lock().unwrap_or_else(|e| e.into_inner());
        for value in file_edits.values() {
            let (bytes, _) = encode(value);
            let mut i = 0usize;
            while let Some(&lead) = bytes.get(i) {
                // Shift-JIS lead bytes start two-byte characters.
                if matches!(lead, 0x81..=0x9F | 0xE0..=0xFC)
                    && let Some(&trail) = bytes.get(i.saturating_add(1))
                {
                    codes.push(u16::from_be_bytes([lead, trail]));
                    i = i.saturating_add(2);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
        codes.sort_unstable();
        codes.dedup();
        drop(codes);
        let (text, n) = localize::apply(layout, &decode(&file.data), file_edits);
        if n == 0 {
            continue;
        }
        let (bytes, lost) = encode(&text);
        if lost {
            lossy.push(file.name.clone());
        }
        file.data = bytes;
        changed = changed.saturating_add(n);
    }
    let mut report = Text::new("{} lines changed from translation.json", &[&changed]);
    if !lossy.is_empty() {
        report = report.and(
            "; some characters have no Shift-JIS form ({}) and show as ?",
            &[&lossy.join(", ")],
        );
    }
    if changed == 0 {
        return Ok((None, report));
    }
    Ok((Some(localize::write_lab(version, &files)?), report))
}

/// Writes every original string to `translation.original.json`, and a
/// starting `translation.json` if there is none; the outcome goes to
/// [`status`]. Needs a started game.
pub fn export(data: &Path) {
    if let Err(e) = write_export(data) {
        set_status(Some(Text::new("Export failed: {}", &[&e])));
    }
}

fn write_export(data: &Path) -> Result<(), String> {
    let lab = ORIGINAL_LAB
        .get()
        .ok_or("start the game once, then export")?;
    let (_, files) = localize::read_lab(lab)?;
    let mut root = serde_json::Map::new();
    for LabFile { name, data, .. } in &files {
        let Some(layout) = localize::layout_of(name) else {
            continue;
        };
        let strings: serde_json::Map<String, serde_json::Value> =
            localize::strings(layout, &decode(data))
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect();
        root.insert(name.clone(), serde_json::Value::Object(strings));
    }
    let json = serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .map_err(|e| e.to_string())?;
    let original = data.join(ORIGINAL);
    std::fs::write(&original, &json).map_err(|e| format!("{}: {e}", original.display()))?;
    let edits = data.join(EDITS);
    let created = !edits.exists();
    if created {
        std::fs::write(&edits, &json).map_err(|e| format!("{}: {e}", edits.display()))?;
    }
    set_status(Some(if created {
        Text::new("Wrote translation.original.json and translation.json", &[])
    } else {
        Text::new(
            "Wrote translation.original.json (translation.json kept)",
            &[],
        )
    }));
    Ok(())
}
