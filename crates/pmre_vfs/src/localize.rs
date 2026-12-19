//! `LOCALIZE.LAB`: the game's text, and rewriting it with edited lines.
//!
//! A LAB archive is a header (`LABN`, version, entry count, name table
//! size), one 16-byte entry per file (name offset, data offset, size,
//! type), the NUL-terminated names, then the data.
//!
//! The text files hold one line per string, in three layouts:
//!
//! ```text
//! talk.txt      OBM0000<TAB>text                 (spoken lines, by voice ID)
//! info.txt      100 "text"                       (# comments)
//! xswinfo.txt   STRING 15 "text"
//! ```
//!
//! The credits are kept line by line, keyed by line number.

use std::collections::BTreeMap;

/// One file of a LAB archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabFile {
    pub name: String,
    pub kind: [u8; 4],
    pub data: Vec<u8>,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    Some(u32::from_le_bytes(bytes.get(at..end)?.try_into().ok()?))
}

fn index(value: u32) -> Option<usize> {
    usize::try_from(value).ok()
}

/// Reads a LAB archive.
pub fn read_lab(bytes: &[u8]) -> Result<(u32, Vec<LabFile>), String> {
    if bytes.get(..4) != Some(b"LABN") {
        return Err("not a LAB archive".into());
    }
    let bad = || "LAB archive is cut short".to_owned();
    let version = u32_at(bytes, 4).ok_or_else(bad)?;
    let count = index(u32_at(bytes, 8).ok_or_else(bad)?).ok_or_else(bad)?;
    let names_at = count
        .checked_mul(16)
        .and_then(|n| n.checked_add(16))
        .ok_or_else(bad)?;
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let at = i
            .checked_mul(16)
            .and_then(|n| n.checked_add(16))
            .ok_or_else(bad)?;
        let field = |k: usize| {
            at.checked_add(k)
                .and_then(|p| u32_at(bytes, p))
                .and_then(index)
                .ok_or_else(bad)
        };
        let name_at = names_at.checked_add(field(0)?).ok_or_else(bad)?;
        let data_at = field(4)?;
        let size = field(8)?;
        let kind: [u8; 4] = at
            .checked_add(12)
            .and_then(|p| bytes.get(p..p.checked_add(4)?))
            .and_then(|k| k.try_into().ok())
            .ok_or_else(bad)?;
        let name_bytes = bytes.get(name_at..).ok_or_else(bad)?;
        let name_len = name_bytes.iter().position(|&b| b == 0).ok_or_else(bad)?;
        let name = String::from_utf8_lossy(&name_bytes[..name_len]).into_owned();
        let data = bytes
            .get(data_at..data_at.checked_add(size).ok_or_else(bad)?)
            .ok_or_else(bad)?
            .to_vec();
        files.push(LabFile { name, kind, data });
    }
    Ok((version, files))
}

/// Writes a LAB archive in the original layout (no padding).
pub fn write_lab(version: u32, files: &[LabFile]) -> Result<Vec<u8>, String> {
    let too_big = || "LAB archive too large".to_owned();
    let mut names = Vec::new();
    let mut name_offsets = Vec::with_capacity(files.len());
    for file in files {
        name_offsets.push(u32::try_from(names.len()).map_err(|_| too_big())?);
        names.extend_from_slice(file.name.as_bytes());
        names.push(0);
    }
    let header_len = files
        .len()
        .checked_mul(16)
        .and_then(|n| n.checked_add(16))
        .ok_or_else(too_big)?;
    let mut data_at = header_len.checked_add(names.len()).ok_or_else(too_big)?;
    let mut out = Vec::new();
    out.extend_from_slice(b"LABN");
    out.extend_from_slice(&version.to_le_bytes());
    let count = u32::try_from(files.len()).map_err(|_| too_big())?;
    out.extend_from_slice(&count.to_le_bytes());
    let names_len = u32::try_from(names.len()).map_err(|_| too_big())?;
    out.extend_from_slice(&names_len.to_le_bytes());
    for (file, name_at) in files.iter().zip(&name_offsets) {
        out.extend_from_slice(&name_at.to_le_bytes());
        out.extend_from_slice(&u32::try_from(data_at).map_err(|_| too_big())?.to_le_bytes());
        let size = u32::try_from(file.data.len()).map_err(|_| too_big())?;
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&file.kind);
        data_at = data_at.checked_add(file.data.len()).ok_or_else(too_big)?;
    }
    out.extend_from_slice(&names);
    for file in files {
        out.extend_from_slice(&file.data);
    }
    Ok(out)
}

/// How a text file of the archive keys its strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// `ID<TAB>text`.
    Tabbed,
    /// `[STRING] number "text"`.
    Quoted,
    /// Every line, keyed by its 1-based number.
    Lines,
}

/// The layout of an archive file with editable text, if it has one.
pub fn layout_of(name: &str) -> Option<Layout> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "talk.txt" => Some(Layout::Tabbed),
        "info.txt" | "xswinfo.txt" => Some(Layout::Quoted),
        _ if lower.starts_with("credits") && lower.ends_with(".txt") => Some(Layout::Lines),
        _ => None,
    }
}

/// One line split around its string: `prefix + value + suffix`.
struct Split<'a> {
    key: String,
    prefix: &'a str,
    value: &'a str,
    suffix: &'a str,
}

fn split_line(layout: Layout, number: usize, line: &str) -> Option<Split<'_>> {
    // The line ending stays with the suffix.
    let body_len = line.trim_end_matches(['\r', '\n']).len();
    let (body, ending) = line.split_at(body_len);
    match layout {
        Layout::Tabbed => {
            let tab = body.find('\t')?;
            let key = body[..tab].trim();
            if key.is_empty() || key.starts_with('#') {
                return None;
            }
            Some(Split {
                key: key.to_owned(),
                prefix: &line[..tab.checked_add(1)?],
                value: &body[tab.checked_add(1)?..],
                suffix: ending,
            })
        }
        Layout::Quoted => {
            let trimmed = body.trim_start();
            if trimmed.starts_with('#') || trimmed.starts_with("//") {
                return None;
            }
            let rest = trimmed
                .strip_prefix("STRING")
                .map_or(trimmed, str::trim_start);
            let digits = rest
                .len()
                .saturating_sub(rest.trim_start_matches(|c: char| c.is_ascii_digit()).len());
            if digits == 0 {
                return None;
            }
            let key = &rest[..digits];
            let open = body.find('"')?;
            let close = body.rfind('"')?;
            if close <= open {
                return None;
            }
            Some(Split {
                key: key.to_owned(),
                prefix: &line[..open.checked_add(1)?],
                value: &body[open.checked_add(1)?..close],
                suffix: &line[close..],
            })
        }
        Layout::Lines => Some(Split {
            key: number.checked_add(1)?.to_string(),
            prefix: "",
            value: body,
            suffix: ending,
        }),
    }
}

/// The strings of a text file, by key, in file order.
pub fn strings(layout: Layout, text: &str) -> Vec<(String, String)> {
    text.split_inclusive('\n')
        .enumerate()
        .filter_map(|(n, line)| split_line(layout, n, line))
        .map(|s| (s.key, s.value.to_owned()))
        .collect()
}

/// A text file with edited strings put in; the number of lines changed.
/// Keys the file does not have are ignored. In quoted files a `"` in a
/// new string would end it early, so it becomes `”`.
pub fn apply(layout: Layout, text: &str, edits: &BTreeMap<String, String>) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut changed = 0usize;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let edit = split_line(layout, n, line).and_then(|s| {
            let new = edits.get(&s.key)?;
            let new = match layout {
                Layout::Quoted => new.replace('"', "”"),
                _ => new.replace(['\r', '\n'], " "),
            };
            (new != s.value).then(|| format!("{}{new}{}", s.prefix, s.suffix))
        });
        match edit {
            Some(line) => {
                out.push_str(&line);
                changed = changed.saturating_add(1);
            }
            None => out.push_str(line),
        }
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_round_trip() {
        let files = vec![
            LabFile {
                name: "talk.txt".into(),
                kind: [0; 4],
                data: b"A\tx\r\n".to_vec(),
            },
            LabFile {
                name: "logo.bmp".into(),
                kind: *b"BM  ",
                data: vec![1, 2, 3],
            },
        ];
        let bytes = write_lab(0x1_0000, &files).unwrap();
        assert_eq!(&bytes[..4], b"LABN");
        // Header, two entries, "talk.txt\0logo.bmp\0", then the data.
        assert_eq!(u32_at(&bytes, 12 + 4 + 4).unwrap(), 16 + 32 + 18);
        assert_eq!(read_lab(&bytes).unwrap(), (0x1_0000, files));
    }

    #[test]
    fn tabbed() {
        let text = "OBM0000\tどこだ？\r\nOBM0001\tなんだ？\r\n";
        assert_eq!(
            strings(Layout::Tabbed, text),
            vec![
                ("OBM0000".to_owned(), "どこだ？".to_owned()),
                ("OBM0001".to_owned(), "なんだ？".to_owned()),
            ]
        );
        let edits = BTreeMap::from([("OBM0001".to_owned(), "何だ？".to_owned())]);
        assert_eq!(
            apply(Layout::Tabbed, text, &edits),
            ("OBM0000\tどこだ？\r\nOBM0001\t何だ？\r\n".to_owned(), 1)
        );
    }

    #[test]
    fn quoted() {
        let text = "# comment \"no\"\r\n100 \"通商連合\"\r\n\tSTRING 15 \"3D\"\r\n";
        assert_eq!(
            strings(Layout::Quoted, text),
            vec![
                ("100".to_owned(), "通商連合".to_owned()),
                ("15".to_owned(), "3D".to_owned()),
            ]
        );
        let edits = BTreeMap::from([
            ("15".to_owned(), "say \"hi\"".to_owned()),
            ("100".to_owned(), "通商連合".to_owned()),
            ("999".to_owned(), "unused".to_owned()),
        ]);
        assert_eq!(
            apply(Layout::Quoted, text, &edits),
            (
                "# comment \"no\"\r\n100 \"通商連合\"\r\n\tSTRING 15 \"say ”hi”\"\r\n".to_owned(),
                1
            )
        );
    }

    #[test]
    fn lines() {
        let text = "\r\n@ Big Ape\r\nLead";
        assert_eq!(
            strings(Layout::Lines, text)[1],
            ("2".to_owned(), "@ Big Ape".to_owned())
        );
        let edits = BTreeMap::from([("3".to_owned(), "リード".to_owned())]);
        assert_eq!(
            apply(Layout::Lines, text, &edits),
            ("\r\n@ Big Ape\r\nリード".to_owned(), 1)
        );
    }

    #[test]
    fn layouts() {
        assert_eq!(layout_of("TALK.TXT"), Some(Layout::Tabbed));
        assert_eq!(layout_of("CREDITS2.txt"), Some(Layout::Lines));
        assert_eq!(layout_of("logo.bmp"), None);
    }
}
