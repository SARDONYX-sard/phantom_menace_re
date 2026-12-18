//! InstallShield 3 `.Z` archive reader.
//!
//! Layout as observed in `GAMEDATA\GOBS\BIG.Z` of the Japanese disc (all
//! values little-endian):
//!
//! | offset | size | field                                  |
//! |--------|------|----------------------------------------|
//! | 0x00   | 4    | signature `0x8C655D13`                 |
//! | 0x0C   | 2    | file count                             |
//! | 0x12   | 4    | archive size                           |
//! | 0x29   | 4    | directory table offset                 |
//! | 0x31   | 2    | directory count                        |
//! | 0x33   | 4    | file table offset                      |
//!
//! Directory entry: `u16 file_count, u16 entry_size, u16 name_len, name`.
//! File entry: `u8 ?, u16 directory, u32 size, u32 compressed_size,
//! u32 data_offset, u32 dos_datetime, u32 attributes, u16 entry_size,
//! 4 bytes ?, u8 name_len, name`. Data is PKWARE DCL imploded.

use std::fmt;
use std::io::Write;

use crate::blast;

pub const SIGNATURE: u32 = 0x8C65_5D13;
const HEADER_SIZE: usize = 0xFF;
const FILE_ENTRY_FIXED: usize = 0x1E;

#[derive(Debug)]
pub enum Error {
    NotArchive,
    Truncated(&'static str),
    Invalid(&'static str),
    Decompress(blast::Error),
    /// The decompressed size differs from the file table.
    SizeMismatch {
        expected: u32,
        actual: u64,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotArchive => f.write_str("not an InstallShield 3 archive"),
            Self::Truncated(what) => write!(f, "truncated archive: {what}"),
            Self::Invalid(what) => write!(f, "invalid archive: {what}"),
            Self::Decompress(e) => write!(f, "decompression failed: {e}"),
            Self::SizeMismatch { expected, actual } => {
                write!(f, "decompressed {actual} bytes, expected {expected}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decompress(e) => Some(e),
            _ => None,
        }
    }
}

impl From<blast::Error> for Error {
    fn from(e: blast::Error) -> Self {
        Self::Decompress(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZFile {
    /// Path inside the archive, directory components separated by `\`.
    pub path: String,
    pub size: u32,
    pub compressed_size: u32,
    pub data_offset: u32,
    pub dos_datetime: u32,
    pub attributes: u32,
}

/// A parsed archive borrowing its bytes.
pub struct ZArchive<'a> {
    data: &'a [u8],
    pub files: Vec<ZFile>,
}

impl<'a> ZArchive<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < HEADER_SIZE || u32_at(data, 0)? != SIGNATURE {
            return Err(Error::NotArchive);
        }
        let file_count = u16_at(data, 0x0C)?;
        let archive_size = u32_at(data, 0x12)?;
        if usize_from(archive_size)? != data.len() {
            return Err(Error::Invalid("archive size does not match data length"));
        }
        let dir_offset = usize_from(u32_at(data, 0x29)?)?;
        let dir_count = u16_at(data, 0x31)?;
        let file_offset = usize_from(u32_at(data, 0x33)?)?;

        let mut directories = Vec::with_capacity(usize::from(dir_count));
        let mut pos = dir_offset;
        for _ in 0..dir_count {
            let entry_size = usize::from(u16_at(data, add(pos, 2)?)?);
            let name_len = usize::from(u16_at(data, add(pos, 4)?)?);
            if entry_size < add(6, name_len)? {
                return Err(Error::Invalid("directory entry too small"));
            }
            let name = slice(data, add(pos, 6)?, name_len, "directory name")?;
            directories.push(latin1(name));
            pos = add(pos, entry_size)?;
        }

        let mut files = Vec::with_capacity(usize::from(file_count));
        let mut pos = file_offset;
        for _ in 0..file_count {
            let fixed = slice(data, pos, FILE_ENTRY_FIXED, "file entry")?;
            let directory = usize::from(u16::from_le_bytes([fixed[1], fixed[2]]));
            let size = le32(&fixed[3..7]);
            let compressed_size = le32(&fixed[7..11]);
            let data_offset = le32(&fixed[11..15]);
            let dos_datetime = le32(&fixed[15..19]);
            let attributes = le32(&fixed[19..23]);
            let entry_size = usize::from(u16::from_le_bytes([fixed[23], fixed[24]]));
            let name_len = usize::from(fixed[29]);
            if entry_size < add(FILE_ENTRY_FIXED, name_len)? {
                return Err(Error::Invalid("file entry too small"));
            }
            let name = latin1(slice(
                data,
                add(pos, FILE_ENTRY_FIXED)?,
                name_len,
                "file name",
            )?);
            let dir = directories
                .get(directory)
                .ok_or(Error::Invalid("file refers to missing directory"))?;
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}\\{name}")
            };
            let end = add(usize_from(data_offset)?, usize_from(compressed_size)?)?;
            if end > data.len() || usize_from(data_offset)? < HEADER_SIZE {
                return Err(Error::Invalid("file data outside archive"));
            }
            files.push(ZFile {
                path,
                size,
                compressed_size,
                data_offset,
                dos_datetime,
                attributes,
            });
            pos = add(pos, entry_size)?;
        }
        Ok(Self { data, files })
    }

    /// Decompresses one file into `writer`, checking the size.
    pub fn extract(&self, file: &ZFile, writer: impl Write) -> Result<(), Error> {
        let start = usize_from(file.data_offset)?;
        let compressed = slice(
            self.data,
            start,
            usize_from(file.compressed_size)?,
            "file data",
        )?;
        let actual = blast::decompress(compressed, writer)?;
        if actual != u64::from(file.size) {
            return Err(Error::SizeMismatch {
                expected: file.size,
                actual,
            });
        }
        Ok(())
    }
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn slice<'d>(data: &'d [u8], at: usize, len: usize, what: &'static str) -> Result<&'d [u8], Error> {
    data.get(at..add(at, len)?).ok_or(Error::Truncated(what))
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, Error> {
    slice(data, at, 2, "header").map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, Error> {
    slice(data, at, 4, "header").map(le32)
}

fn add(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b).ok_or(Error::Invalid("offset overflow"))
}

fn usize_from(v: u32) -> Result<usize, Error> {
    usize::try_from(v).map_err(|_| Error::Invalid("value does not fit usize"))
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    /// blast.c reference vector: decompresses to "AIAIAIAIAIAIA".
    const STREAM: [u8; 8] = [0x00, 0x04, 0x82, 0x24, 0x25, 0x8f, 0x80, 0x7f];

    fn put16(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// One file `a.txt` in a subdirectory `sub`, mirroring BIG.Z's layout.
    fn build(dir_name: &str) -> Vec<u8> {
        let data_at = HEADER_SIZE;
        let dir_at = data_at + STREAM.len();
        let dir_entry = 6 + dir_name.len() + 5;
        let file_at = dir_at + dir_entry;
        let name = b"a.txt";
        let file_entry = FILE_ENTRY_FIXED + name.len() + 13;
        let total = file_at + file_entry;

        let mut b = vec![0u8; total];
        put32(&mut b, 0, SIGNATURE);
        put16(&mut b, 0x0C, 1);
        put32(&mut b, 0x12, total as u32);
        put32(&mut b, 0x29, dir_at as u32);
        put16(&mut b, 0x31, 1);
        put32(&mut b, 0x33, file_at as u32);
        b[data_at..dir_at].copy_from_slice(&STREAM);

        put16(&mut b, dir_at, 1);
        put16(&mut b, dir_at + 2, dir_entry as u16);
        put16(&mut b, dir_at + 4, dir_name.len() as u16);
        b[dir_at + 6..dir_at + 6 + dir_name.len()].copy_from_slice(dir_name.as_bytes());

        put32(&mut b, file_at + 3, 13);
        put32(&mut b, file_at + 7, STREAM.len() as u32);
        put32(&mut b, file_at + 11, data_at as u32);
        put32(&mut b, file_at + 19, 0x20);
        put16(&mut b, file_at + 23, file_entry as u16);
        b[file_at + 29] = name.len() as u8;
        b[file_at + 30..file_at + 30 + name.len()].copy_from_slice(name);
        b
    }

    #[test]
    fn parses_and_extracts() {
        let bytes = build("sub");
        let archive = ZArchive::parse(&bytes).unwrap();
        assert_eq!(archive.files.len(), 1);
        let file = &archive.files[0];
        assert_eq!(file.path, "sub\\a.txt");
        assert_eq!(file.size, 13);
        assert_eq!(file.attributes, 0x20);
        let mut out = Vec::new();
        archive.extract(file, &mut out).unwrap();
        assert_eq!(out, b"AIAIAIAIAIAIA");
    }

    #[test]
    fn root_directory_has_no_prefix() {
        let bytes = build("");
        let archive = ZArchive::parse(&bytes).unwrap();
        assert_eq!(archive.files[0].path, "a.txt");
    }

    #[test]
    fn size_mismatch_is_reported() {
        let mut bytes = build("");
        let file_at = u32::from_le_bytes(bytes[0x33..0x37].try_into().unwrap()) as usize;
        put32(&mut bytes, file_at + 3, 14);
        let archive = ZArchive::parse(&bytes).unwrap();
        let err = archive.extract(&archive.files[0], Vec::new()).unwrap_err();
        assert!(matches!(
            err,
            Error::SizeMismatch {
                expected: 14,
                actual: 13
            }
        ));
    }

    #[test]
    fn rejects_other_data() {
        assert!(matches!(
            ZArchive::parse(&[0u8; 300]),
            Err(Error::NotArchive)
        ));
        assert!(matches!(ZArchive::parse(b"short"), Err(Error::NotArchive)));
    }

    #[test]
    fn corrupted_bytes_never_panic() {
        let base = build("sub");
        for at in 0..base.len() {
            for value in [0x00, 0x80, 0xFF] {
                let mut bytes = base.clone();
                bytes[at] = value;
                if let Ok(archive) = ZArchive::parse(&bytes) {
                    for file in &archive.files {
                        let _ = archive.extract(file, Vec::new());
                    }
                }
            }
        }
    }
}
