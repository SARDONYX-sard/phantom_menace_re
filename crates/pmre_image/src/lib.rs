//! Read-only ISO 9660 reader with Joliet support.
//!
//! Only what the original game disc needs is implemented: 2048-byte logical
//! blocks, single-extent files and the Joliet supplementary volume
//! descriptor for mixed-case long names. Every on-disc value is validated, so
//! a damaged image produces an [`Error`] instead of a panic.

use std::collections::HashSet;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

/// Logical block size supported by this reader.
pub const SECTOR_SIZE: u32 = 2048;

const SECTOR_LEN: usize = SECTOR_SIZE as usize;
const FIRST_DESCRIPTOR_LBA: u32 = 16;
/// Upper bound on descriptors scanned before giving up on a terminator.
const MAX_DESCRIPTORS: u32 = 64;
/// Upper bound on a single directory's size, to reject absurd extents.
const MAX_DIR_SIZE: u32 = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

const FLAG_DIRECTORY: u8 = 0x02;
const FLAG_MULTI_EXTENT: u8 = 0x80;

/// Errors produced while reading an image.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// No ISO 9660 primary volume descriptor was found.
    NotIso,
    /// The image uses a feature this reader does not implement.
    Unsupported(&'static str),
    /// An on-disc structure is inconsistent.
    Corrupt(&'static str),
    /// A path lookup failed.
    NotFound(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::NotIso => f.write_str("not an ISO 9660 image"),
            Self::Unsupported(what) => write!(f, "unsupported ISO feature: {what}"),
            Self::Corrupt(what) => write!(f, "corrupt ISO image: {what}"),
            Self::NotFound(path) => write!(f, "not found in image: {path}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A file or directory in the image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path from the root, components separated by `/`. Empty for the root.
    pub path: String,
    /// First logical block of the data.
    pub extent: u32,
    /// Data length in bytes.
    pub size: u32,
    pub is_dir: bool,
}

impl Entry {
    /// Last path component.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }
}

/// An opened ISO image.
pub struct IsoImage<R> {
    reader: R,
    volume_id: String,
    joliet: bool,
    root: Entry,
}

impl<R: Read + Seek> IsoImage<R> {
    /// Parses the volume descriptors. Joliet names are used when present.
    pub fn open(mut reader: R) -> Result<Self> {
        let mut primary: Option<(String, Entry)> = None;
        let mut joliet_root: Option<Entry> = None;
        let mut sector = [0u8; SECTOR_LEN];

        for index in 0..MAX_DESCRIPTORS {
            let lba = FIRST_DESCRIPTOR_LBA
                .checked_add(index)
                .ok_or(Error::Corrupt("descriptor index overflow"))?;
            if read_sector(&mut reader, lba, &mut sector).is_err() {
                break;
            }
            if &sector[1..6] != b"CD001" {
                break;
            }
            match sector[0] {
                1 if primary.is_none() => {
                    let block_size = u16::from_le_bytes([sector[128], sector[129]]);
                    if u32::from(block_size) != SECTOR_SIZE {
                        return Err(Error::Unsupported("logical block size other than 2048"));
                    }
                    let volume_id = latin1(&sector[40..72]).trim_end().to_owned();
                    primary = Some((volume_id, parse_root(&sector)?));
                }
                2 if is_joliet(&sector) && joliet_root.is_none() => {
                    joliet_root = Some(parse_root(&sector)?);
                }
                255 => break,
                _ => {}
            }
        }

        let (volume_id, primary_root) = primary.ok_or(Error::NotIso)?;
        let joliet = joliet_root.is_some();
        Ok(Self {
            reader,
            volume_id,
            joliet,
            root: joliet_root.unwrap_or(primary_root),
        })
    }

    pub fn volume_id(&self) -> &str {
        &self.volume_id
    }

    /// Whether names come from the Joliet descriptor.
    pub fn is_joliet(&self) -> bool {
        self.joliet
    }

    pub fn root(&self) -> &Entry {
        &self.root
    }

    /// Lists the direct children of `dir`, excluding `.` and `..`.
    pub fn read_dir(&mut self, dir: &Entry) -> Result<Vec<Entry>> {
        if !dir.is_dir {
            return Err(Error::NotFound(format!("{} is not a directory", dir.path)));
        }
        if dir.size > MAX_DIR_SIZE {
            return Err(Error::Corrupt("directory too large"));
        }
        let data = self.read_extent(dir.extent, dir.size)?;
        parse_directory(&data, &dir.path, self.joliet)
    }

    /// Lists every entry below the root, depth first, in on-disc order.
    pub fn walk(&mut self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut visited = HashSet::from([self.root.extent]);
        let root = self.root.clone();
        self.walk_into(&root, 0, &mut visited, &mut out)?;
        Ok(out)
    }

    fn walk_into(
        &mut self,
        dir: &Entry,
        depth: usize,
        visited: &mut HashSet<u32>,
        out: &mut Vec<Entry>,
    ) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(Error::Corrupt("directory nesting too deep"));
        }
        for entry in self.read_dir(dir)? {
            let descend = entry.is_dir && visited.insert(entry.extent);
            out.push(entry.clone());
            if descend {
                // depth < MAX_DEPTH, so this cannot overflow.
                self.walk_into(&entry, depth.saturating_add(1), visited, out)?;
            }
        }
        Ok(())
    }

    /// Finds an entry by path. Matching is ASCII case-insensitive and accepts
    /// both `/` and `\` as separators.
    pub fn find(&mut self, path: &str) -> Result<Entry> {
        let mut current = self.root.clone();
        for component in path.split(['/', '\\']).filter(|c| !c.is_empty()) {
            current = self
                .read_dir(&current)?
                .into_iter()
                .find(|e| e.name().eq_ignore_ascii_case(component))
                .ok_or_else(|| Error::NotFound(path.to_owned()))?;
        }
        Ok(current)
    }

    /// Reads a whole file into memory.
    pub fn read_file(&mut self, entry: &Entry) -> Result<Vec<u8>> {
        if entry.is_dir {
            return Err(Error::NotFound(format!("{} is a directory", entry.path)));
        }
        self.read_extent(entry.extent, entry.size)
    }

    /// Returns a reader limited to the file's data, for streaming.
    pub fn open_file(&mut self, entry: &Entry) -> Result<io::Take<&mut R>> {
        if entry.is_dir {
            return Err(Error::NotFound(format!("{} is a directory", entry.path)));
        }
        self.reader
            .seek(SeekFrom::Start(sector_offset(entry.extent)))?;
        Ok((&mut self.reader).take(u64::from(entry.size)))
    }

    fn read_extent(&mut self, extent: u32, size: u32) -> Result<Vec<u8>> {
        self.reader.seek(SeekFrom::Start(sector_offset(extent)))?;
        let len = usize::try_from(size).map_err(|_| Error::Corrupt("extent too large"))?;
        let mut data = vec![0u8; len];
        self.reader
            .read_exact(&mut data)
            .map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof => Error::Corrupt("extent past end of image"),
                _ => Error::Io(e),
            })?;
        Ok(data)
    }
}

/// Byte offset of a logical block. Cannot overflow: `u32::MAX * 2048 < u64::MAX`.
fn sector_offset(lba: u32) -> u64 {
    u64::from(lba).saturating_mul(u64::from(SECTOR_SIZE))
}

fn read_sector<R: Read + Seek>(
    reader: &mut R,
    lba: u32,
    buf: &mut [u8; SECTOR_LEN],
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(sector_offset(lba)))?;
    reader.read_exact(buf)
}

fn is_joliet(descriptor: &[u8; SECTOR_LEN]) -> bool {
    let escape = &descriptor[88..91];
    matches!(escape, b"%/@" | b"%/C" | b"%/E")
}

fn parse_root(descriptor: &[u8; SECTOR_LEN]) -> Result<Entry> {
    let record = &descriptor[156..190];
    if record[0] < 34 {
        return Err(Error::Corrupt("root directory record too short"));
    }
    let (extent, size, flags) = record_fields(record);
    if flags & FLAG_DIRECTORY == 0 {
        return Err(Error::Corrupt("root record is not a directory"));
    }
    Ok(Entry {
        path: String::new(),
        extent,
        size,
        is_dir: true,
    })
}

/// Extent, data length and flags of a directory record at least 33 bytes long.
fn record_fields(record: &[u8]) -> (u32, u32, u8) {
    let extent = u32::from_le_bytes([record[2], record[3], record[4], record[5]]);
    let size = u32::from_le_bytes([record[10], record[11], record[12], record[13]]);
    (extent, size, record[25])
}

fn parse_directory(data: &[u8], parent: &str, joliet: bool) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut pos = 0usize;

    while pos < data.len() {
        let len = usize::from(data[pos]);
        if len == 0 {
            // Records never span sectors; zero padding fills the rest.
            pos = next_sector_boundary(pos)?;
            continue;
        }
        let end = pos
            .checked_add(len)
            .filter(|&end| end <= data.len())
            .ok_or(Error::Corrupt("directory record past end of directory"))?;
        if pos / SECTOR_LEN != end.saturating_sub(1) / SECTOR_LEN {
            return Err(Error::Corrupt("directory record crosses a sector boundary"));
        }
        let record = &data[pos..end];
        if record.len() < 33 {
            return Err(Error::Corrupt("directory record too short"));
        }
        let name_len = usize::from(record[32]);
        let name_bytes = record
            .get(33..33usize.saturating_add(name_len))
            .ok_or(Error::Corrupt("file identifier past end of record"))?;
        pos = end;

        if name_bytes == [0] || name_bytes == [1] {
            continue; // "." and ".."
        }
        let (extent, size, flags) = record_fields(record);
        if flags & FLAG_MULTI_EXTENT != 0 {
            return Err(Error::Unsupported("multi-extent files"));
        }
        let name = if joliet {
            ucs2_be(name_bytes)
        } else {
            latin1(name_bytes)
        };
        let name = clean_name(&name);
        if name.is_empty() || name.contains(['/', '\\']) {
            return Err(Error::Corrupt("invalid file identifier"));
        }
        let path = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        entries.push(Entry {
            path,
            extent,
            size,
            is_dir: flags & FLAG_DIRECTORY != 0,
        });
    }
    Ok(entries)
}

fn next_sector_boundary(pos: usize) -> Result<usize> {
    (pos / SECTOR_LEN)
        .checked_add(1)
        .and_then(|n| n.checked_mul(SECTOR_LEN))
        .ok_or(Error::Corrupt("directory offset overflow"))
}

/// Strips the `;1` version suffix and the trailing dot of extension-less names.
fn clean_name(name: &str) -> &str {
    let name = name.split_once(';').map_or(name, |(base, _)| base);
    name.strip_suffix('.').unwrap_or(name)
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn ucs2_be(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const WMAIN_SIZE: u32 = 3000;

    fn record(name: &[u8], extent: u32, size: u32, dir: bool) -> Vec<u8> {
        let mut len = 33 + name.len();
        if len % 2 == 1 {
            len += 1;
        }
        let mut r = vec![0u8; len];
        r[0] = len as u8;
        r[2..6].copy_from_slice(&extent.to_le_bytes());
        r[6..10].copy_from_slice(&extent.to_be_bytes());
        r[10..14].copy_from_slice(&size.to_le_bytes());
        r[14..18].copy_from_slice(&size.to_be_bytes());
        r[25] = if dir { FLAG_DIRECTORY } else { 0 };
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name);
        r
    }

    fn ucs2(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_be_bytes).collect()
    }

    fn put_dir(img: &mut [u8], lba: u32, records: &[Vec<u8>]) {
        let mut pos = lba as usize * SECTOR_LEN;
        for r in records {
            img[pos..pos + r.len()].copy_from_slice(r);
            pos += r.len();
        }
    }

    fn descriptor(img: &mut [u8], lba: u32, kind: u8, root_extent: u32, joliet: bool) {
        let s = &mut img[lba as usize * SECTOR_LEN..][..SECTOR_LEN];
        s[0] = kind;
        s[1..6].copy_from_slice(b"CD001");
        s[6] = 1;
        if kind == 255 {
            return;
        }
        s[40..72].fill(b' ');
        s[40..56].copy_from_slice(b"ThePhantomMenace");
        if joliet {
            s[88..91].copy_from_slice(b"%/E");
        }
        s[128..130].copy_from_slice(&(SECTOR_SIZE as u16).to_le_bytes());
        s[156..190].copy_from_slice(&record(&[0], root_extent, SECTOR_SIZE, true));
    }

    /// Layout: 16 PVD, 17 SVD or terminator, 18 terminator, 19-20 ISO dirs,
    /// 21-22 Joliet dirs, 23 AUTORUN.INF, 24-25 WMAIN.EXE.
    fn build_image(with_joliet: bool) -> Vec<u8> {
        let mut img = vec![0u8; 26 * SECTOR_LEN];
        descriptor(&mut img, 16, 1, 19, false);
        if with_joliet {
            descriptor(&mut img, 17, 2, 21, true);
        } else {
            descriptor(&mut img, 17, 255, 0, false);
        }
        descriptor(&mut img, 18, 255, 0, false);

        put_dir(
            &mut img,
            19,
            &[
                record(&[0], 19, SECTOR_SIZE, true),
                record(&[1], 19, SECTOR_SIZE, true),
                record(b"AUTORUN.INF;1", 23, 5, false),
                record(b"GAMEDATA", 20, SECTOR_SIZE, true),
            ],
        );
        put_dir(
            &mut img,
            20,
            &[
                record(&[0], 20, SECTOR_SIZE, true),
                record(&[1], 19, SECTOR_SIZE, true),
                record(b"WMAIN.EXE;1", 24, WMAIN_SIZE, false),
            ],
        );
        put_dir(
            &mut img,
            21,
            &[
                record(&[0], 21, SECTOR_SIZE, true),
                record(&[1], 21, SECTOR_SIZE, true),
                record(&ucs2("AUTORUN.INF;1"), 23, 5, false),
                record(&ucs2("GameData"), 22, SECTOR_SIZE, true),
            ],
        );
        put_dir(
            &mut img,
            22,
            &[
                record(&[0], 22, SECTOR_SIZE, true),
                record(&[1], 21, SECTOR_SIZE, true),
                record(&ucs2("The Phantom Menace.lnk"), 24, WMAIN_SIZE, false),
            ],
        );
        img[23 * SECTOR_LEN..][..5].copy_from_slice(b"hello");
        for (i, b) in img[24 * SECTOR_LEN..][..WMAIN_SIZE as usize]
            .iter_mut()
            .enumerate()
        {
            *b = (i % 251) as u8;
        }
        img
    }

    #[test]
    fn primary_volume_walk_and_read() {
        let mut iso = IsoImage::open(Cursor::new(build_image(false))).unwrap();
        assert_eq!(iso.volume_id(), "ThePhantomMenace");
        assert!(!iso.is_joliet());

        let paths: Vec<_> = iso.walk().unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(paths, ["AUTORUN.INF", "GAMEDATA", "GAMEDATA/WMAIN.EXE"]);

        let wmain = iso.find(r"gamedata\wmain.exe").unwrap();
        let data = iso.read_file(&wmain).unwrap();
        assert_eq!(data.len(), WMAIN_SIZE as usize);
        assert_eq!(data[2047], (2047 % 251) as u8);
        assert_eq!(data[2048], (2048 % 251) as u8);

        let mut streamed = Vec::new();
        iso.open_file(&wmain)
            .unwrap()
            .read_to_end(&mut streamed)
            .unwrap();
        assert_eq!(streamed, data);
    }

    #[test]
    fn joliet_names_are_preferred() {
        let mut iso = IsoImage::open(Cursor::new(build_image(true))).unwrap();
        assert!(iso.is_joliet());
        let paths: Vec<_> = iso.walk().unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(
            paths,
            ["AUTORUN.INF", "GameData", "GameData/The Phantom Menace.lnk"]
        );
        let autorun = iso.find("autorun.inf").unwrap();
        assert_eq!(iso.read_file(&autorun).unwrap(), b"hello");
    }

    #[test]
    fn missing_path_is_not_found() {
        let mut iso = IsoImage::open(Cursor::new(build_image(false))).unwrap();
        assert!(matches!(
            iso.find("GAMEDATA/NOPE.EXE"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(iso.find("AUTORUN.INF/X"), Err(Error::NotFound(_))));
    }

    #[test]
    fn non_iso_is_rejected() {
        let result = IsoImage::open(Cursor::new(vec![0u8; 40 * SECTOR_LEN]));
        assert!(matches!(result, Err(Error::NotIso)));
        let result = IsoImage::open(Cursor::new(vec![0u8; 100]));
        assert!(matches!(result, Err(Error::NotIso)));
    }

    #[test]
    fn overlong_name_is_corrupt_not_panic() {
        let mut img = build_image(false);
        // First child record of the root starts after "." and ".." (34 bytes each).
        img[19 * SECTOR_LEN + 68 + 32] = 0xFF;
        let mut iso = IsoImage::open(Cursor::new(img)).unwrap();
        assert!(matches!(iso.walk(), Err(Error::Corrupt(_))));
    }

    #[test]
    fn record_crossing_sector_is_corrupt() {
        let filler = record(&[b'F'; 221], 1, 1, false);
        assert_eq!(filler.len(), 254);
        let mut data = filler.repeat(8); // 2032 bytes
        data.extend_from_slice(&record(b"CROSS.BIN;1", 1, 1, false));
        data.resize(2 * SECTOR_LEN, 0);
        assert!(matches!(
            parse_directory(&data, "", false),
            Err(Error::Corrupt(_))
        ));

        data.truncate(8 * 254);
        data.resize(2 * SECTOR_LEN, 0);
        assert_eq!(parse_directory(&data, "", false).unwrap().len(), 8);
    }

    #[test]
    fn extent_past_end_is_corrupt() {
        let mut img = build_image(false);
        let rec = 19 * SECTOR_LEN + 68;
        img[rec + 2..rec + 6].copy_from_slice(&1000u32.to_le_bytes());
        let mut iso = IsoImage::open(Cursor::new(img)).unwrap();
        let autorun = iso.find("AUTORUN.INF").unwrap();
        assert!(matches!(iso.read_file(&autorun), Err(Error::Corrupt(_))));
    }

    #[test]
    fn directory_cycle_terminates() {
        let mut img = build_image(false);
        // Make WMAIN.EXE a directory pointing back at the root.
        let rec = 20 * SECTOR_LEN + 68;
        img[rec + 2..rec + 6].copy_from_slice(&19u32.to_le_bytes());
        img[rec + 10..rec + 14].copy_from_slice(&SECTOR_SIZE.to_le_bytes());
        img[rec + 25] = FLAG_DIRECTORY;
        let mut iso = IsoImage::open(Cursor::new(img)).unwrap();
        assert_eq!(iso.walk().unwrap().len(), 3);
    }

    #[test]
    fn clean_name_strips_version_and_dot() {
        assert_eq!(clean_name("TPM.EXE;1"), "TPM.EXE");
        assert_eq!(clean_name("README.;1"), "README");
        assert_eq!(clean_name("GAMEDATA"), "GAMEDATA");
    }
}
