//! Virtual file system and registry for running the game from the disc image.
//!
//! The game expects an installed copy: an install directory (its working
//! directory) and a CD path stored in the registry. Nothing is installed;
//! instead both are virtual paths on a drive that only exists inside the
//! loader:
//!
//! - `<install>\X` resolves to an in-memory overlay (e.g. the expanded
//!   `GOBS\BIG.LAB`), a host mount (saves, settings), the disc's
//!   `GAMEDATA\X`, or the disc's `GAMEDATA\BIN\X`, in that order.
//! - `<cd>\X` resolves to the disc's `X`.
//!
//! Paths outside the virtual drive are reported as [`Resolved::Outside`] so
//! the caller can pass them to the real file system.

pub mod localize;
pub mod registry;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Virtual install directory; the game's working directory.
pub const INSTALL_ROOT: &str = "V:\\TPM";
/// Virtual CD root, stored as the registry's `CD Path`.
pub const CD_ROOT: &str = "V:\\CD";

/// A file on the disc image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscFile {
    pub extent: u32,
    pub size: u32,
}

/// Content of a virtual file.
#[derive(Debug, Clone)]
pub enum FileData {
    Disc(DiscFile),
    Memory(Arc<[u8]>),
}

impl FileData {
    pub fn len(&self) -> u64 {
        match self {
            Self::Disc(f) => u64::from(f.size),
            Self::Memory(m) => m.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone)]
pub enum Node {
    Dir,
    File(FileData),
}

/// A node with its display path (original letter case).
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: String,
    pub node: Node,
}

impl Entry {
    pub fn name(&self) -> &str {
        self.path.rsplit('\\').next().unwrap_or(&self.path)
    }
}

/// Result of resolving a path.
#[derive(Debug, Clone)]
pub enum Resolved<'a> {
    /// A read-only virtual file or directory.
    Virtual(&'a Entry),
    /// A writable path on the host (saves, settings).
    Host(PathBuf),
    /// Inside the virtual drive but absent. `parent_exists` tells whether a
    /// file could be created there (the caller decides what writes mean).
    Missing { path: String, parent_exists: bool },
    /// Not on the virtual drive: use the real file system with this path.
    Outside(String),
}

/// One disc entry as listed by the image reader.
#[derive(Debug, Clone)]
pub struct DiscEntry {
    /// `/`-separated path from the disc root.
    pub path: String,
    pub is_dir: bool,
    pub file: DiscFile,
}

#[derive(Debug, Default)]
pub struct Vfs {
    /// Uppercase normalized path -> entry.
    nodes: BTreeMap<String, Entry>,
    /// Uppercase normalized virtual prefix -> host path. Longest match wins.
    mounts: Vec<(String, PathBuf)>,
}

impl Vfs {
    /// Builds the tree from the disc listing.
    pub fn new(disc: &[DiscEntry]) -> Self {
        let mut vfs = Self::default();
        vfs.insert_dir(INSTALL_ROOT);
        vfs.insert_dir(CD_ROOT);
        for entry in disc {
            let rel = entry.path.replace('/', "\\");
            vfs.insert_disc(&format!("{CD_ROOT}\\{rel}"), entry);
        }
        // GAMEDATA first so it wins over the flattened BIN directory.
        for prefix in ["GAMEDATA\\", "GAMEDATA\\BIN\\"] {
            for entry in disc {
                let rel = entry.path.replace('/', "\\");
                let Some(rest) = strip_prefix_ignore_case(&rel, prefix) else {
                    continue;
                };
                let virtual_path = format!("{INSTALL_ROOT}\\{rest}");
                if !vfs.nodes.contains_key(&key(&virtual_path)) {
                    vfs.insert_disc(&virtual_path, entry);
                }
            }
        }
        vfs
    }

    /// Adds or replaces an in-memory file. `path` must be absolute on the
    /// virtual drive.
    pub fn add_memory_file(&mut self, path: &str, data: Arc<[u8]>) {
        let path = normalize(INSTALL_ROOT, path).unwrap_or_else(|| path.to_owned());
        self.insert(&path, Node::File(FileData::Memory(data)));
    }

    /// Maps a virtual file or directory to a host path. Writes go there.
    pub fn mount_host(&mut self, virtual_path: &str, host: PathBuf) {
        let path = normalize(INSTALL_ROOT, virtual_path).unwrap_or_else(|| virtual_path.to_owned());
        if let Some(parent) = parent(&path) {
            self.insert_dir(parent);
        }
        self.mounts.push((key(&path), host));
        self.mounts
            .sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
    }

    /// Resolves a path the game passed, relative to the virtual install
    /// directory.
    pub fn resolve(&self, path: &str) -> Resolved<'_> {
        let Some(normalized) = normalize(INSTALL_ROOT, path) else {
            return Resolved::Outside(path.to_owned());
        };
        if !is_virtual(&normalized) {
            return Resolved::Outside(normalized);
        }
        let k = key(&normalized);
        for (prefix, host) in &self.mounts {
            if k == *prefix {
                return Resolved::Host(host.clone());
            }
            if let Some(rest) = k
                .strip_prefix(prefix.as_str())
                .and_then(|r| r.strip_prefix('\\'))
            {
                // Keep the caller's letter case for the host file name.
                let tail = &normalized[normalized.len().saturating_sub(rest.len())..];
                return Resolved::Host(tail.split('\\').fold(host.clone(), |p, c| p.join(c)));
            }
        }
        if let Some(entry) = self.nodes.get(&k) {
            return Resolved::Virtual(entry);
        }
        let parent_exists = parent(&normalized)
            .and_then(|p| self.nodes.get(&key(p)))
            .is_some_and(|e| matches!(e.node, Node::Dir));
        Resolved::Missing {
            path: normalized,
            parent_exists,
        }
    }

    /// Lists a virtual directory's children (no host mounts).
    pub fn list_dir(&self, dir: &str) -> Vec<&Entry> {
        let Some(normalized) = normalize(INSTALL_ROOT, dir) else {
            return Vec::new();
        };
        let prefix = format!("{}\\", key(&normalized));
        self.nodes
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter(|(k, _)| !k[prefix.len()..].contains('\\'))
            .map(|(_, e)| e)
            .collect()
    }

    /// Host mounts whose virtual path lies directly inside `dir`, with the
    /// display name of the mount point (e.g. `SAVE` in the install root).
    pub fn mounts_in(&self, dir: &str) -> Vec<(&str, &PathBuf)> {
        let Some(normalized) = normalize(INSTALL_ROOT, dir) else {
            return Vec::new();
        };
        let prefix = format!("{}\\", key(&normalized));
        self.mounts
            .iter()
            .filter_map(|(k, host)| {
                let name = k.strip_prefix(&prefix)?;
                (!name.contains('\\')).then_some((name, host))
            })
            .collect()
    }

    fn insert_disc(&mut self, path: &str, entry: &DiscEntry) {
        let node = if entry.is_dir {
            Node::Dir
        } else {
            Node::File(FileData::Disc(entry.file))
        };
        self.insert(path, node);
    }

    fn insert_dir(&mut self, path: &str) {
        if !self.nodes.contains_key(&key(path)) {
            self.insert(path, Node::Dir);
        }
    }

    fn insert(&mut self, path: &str, node: Node) {
        if let Some(parent) = parent(path) {
            self.insert_dir(parent);
        }
        self.nodes.insert(
            key(path),
            Entry {
                path: path.to_owned(),
                node,
            },
        );
    }
}

/// Whether a normalized path is on the virtual drive.
pub fn is_virtual(normalized: &str) -> bool {
    normalized.len() >= 2 && normalized[..2].eq_ignore_ascii_case(&INSTALL_ROOT[..2])
}

/// Normalizes a Windows path: makes it absolute against `cwd`, uses `\`,
/// removes empty, `.` and `..` components. Returns `None` for UNC and
/// device paths, which are never virtual.
pub fn normalize(cwd: &str, path: &str) -> Option<String> {
    let path = path.replace('/', "\\");
    if path.starts_with("\\\\") {
        return None;
    }
    let bytes = path.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic();
    let (drive, rest) = if has_drive {
        (path[..2].to_ascii_uppercase(), path[2..].to_owned())
    } else if path.starts_with('\\') {
        (cwd.get(..2)?.to_ascii_uppercase(), path)
    } else {
        (
            cwd.get(..2)?.to_ascii_uppercase(),
            format!("{}\\{path}", cwd.get(2..)?),
        )
    };

    let mut parts: Vec<&str> = Vec::new();
    for component in rest.split('\\') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    let mut out = drive;
    if parts.is_empty() {
        out.push('\\');
    }
    for part in parts {
        out.push('\\');
        out.push_str(part);
    }
    Some(out)
}

/// Matches a file name against a `FindFirstFile` pattern: `*` and `?`
/// wildcards, ASCII case-insensitive, and `*.*` matching every name (also
/// names without a dot), as on Windows.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    if pattern == "*.*" || pattern == "*" {
        return true;
    }
    let p: Vec<char> = pattern.chars().map(|c| c.to_ascii_uppercase()).collect();
    let n: Vec<char> = name.chars().map(|c| c.to_ascii_uppercase()).collect();
    // Iterative glob matching with single-star backtracking.
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi = pi.saturating_add(1);
            }
            Some(&c) if c == '?' || c == n[ni] => {
                pi = pi.saturating_add(1);
                ni = ni.saturating_add(1);
            }
            _ => match star {
                Some((sp, sn)) => {
                    pi = sp.saturating_add(1);
                    ni = sn.saturating_add(1);
                    star = Some((sp, ni));
                }
                None => return false,
            },
        }
    }
    p[pi.min(p.len())..].iter().all(|&c| c == '*')
}

fn key(path: &str) -> String {
    path.to_ascii_uppercase()
}

fn parent(path: &str) -> Option<&str> {
    let (head, _) = path.rsplit_once('\\')?;
    // "V:\TPM" -> "V:" is the drive itself, which has no entry.
    (head.len() > 2).then_some(head)
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc_file(path: &str, extent: u32, size: u32) -> DiscEntry {
        DiscEntry {
            path: path.into(),
            is_dir: false,
            file: DiscFile { extent, size },
        }
    }

    fn disc_dir(path: &str) -> DiscEntry {
        DiscEntry {
            path: path.into(),
            is_dir: true,
            file: DiscFile { extent: 0, size: 0 },
        }
    }

    fn sample() -> Vfs {
        Vfs::new(&[
            disc_file("TPM.EXE", 10, 100),
            disc_dir("GAMEDATA"),
            disc_dir("GAMEDATA/BIN"),
            disc_file("GAMEDATA/BIN/WMAIN.EXE", 20, 200),
            disc_file("GAMEDATA/BIN/MSS32.DLL", 21, 210),
            disc_dir("GAMEDATA/GOBS"),
            disc_file("GAMEDATA/GOBS/BIG.Z", 30, 300),
            disc_file("GAMEDATA/GOBS/VOICE.LAB", 31, 310),
            disc_dir("GAMEDATA/LEVEL"),
            disc_file("GAMEDATA/LEVEL/QUEEN.B3D", 40, 400),
        ])
    }

    fn disc(resolved: Resolved<'_>) -> DiscFile {
        match resolved {
            Resolved::Virtual(Entry {
                node: Node::File(FileData::Disc(f)),
                ..
            }) => *f,
            other => panic!("expected disc file, got {other:?}"),
        }
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*.M3D", "mssfast.m3d"));
        assert!(!wildcard_match("*.M3D", "mss32.dll"));
        assert!(wildcard_match("*.*", "README"));
        assert!(wildcard_match("Zanzi??.sav", "ZANZI01.SAV"));
        assert!(!wildcard_match("Zanzi??.sav", "Zanzi1.sav"));
        assert!(wildcard_match("a*b*c", "aXXbYYc"));
        assert!(!wildcard_match("a*b*c", "aXXbYY"));
        assert!(wildcard_match("BIG.LAB", "big.lab"));
    }

    #[test]
    fn normalize_paths() {
        let cwd = INSTALL_ROOT;
        assert_eq!(
            normalize(cwd, ".\\save\\a.sav").unwrap(),
            "V:\\TPM\\save\\a.sav"
        );
        assert_eq!(
            normalize(cwd, "gobs\\big.lab").unwrap(),
            "V:\\TPM\\gobs\\big.lab"
        );
        assert_eq!(
            normalize(cwd, "V:\\CD\\\\gamedata\\").unwrap(),
            "V:\\CD\\gamedata"
        );
        assert_eq!(normalize(cwd, "v:/cd/../tpm/./x").unwrap(), "V:\\tpm\\x");
        assert_eq!(normalize(cwd, "\\x").unwrap(), "V:\\x");
        assert_eq!(normalize(cwd, "c:\\windows\\..\\..").unwrap(), "C:\\");
        assert_eq!(normalize(cwd, "\\\\server\\share"), None);
    }

    #[test]
    fn install_root_maps_gamedata_and_bin() {
        let vfs = sample();
        assert_eq!(disc(vfs.resolve("level\\queen.b3d")).extent, 40);
        assert_eq!(disc(vfs.resolve(".\\gobs\\VOICE.LAB")).extent, 31);
        assert_eq!(disc(vfs.resolve("WMAIN.EXE")).extent, 20);
        assert_eq!(disc(vfs.resolve("V:\\TPM\\bin\\mss32.dll")).extent, 21);
    }

    #[test]
    fn cd_root_maps_disc_root() {
        let vfs = sample();
        assert_eq!(disc(vfs.resolve("V:\\CD\\TPM.EXE")).extent, 10);
        assert_eq!(
            disc(vfs.resolve("V:\\CD\\\\gamedata\\gobs\\big.z")).extent,
            30
        );
    }

    #[test]
    fn memory_file_replaces_disc_file() {
        let mut vfs = sample();
        vfs.add_memory_file("V:\\CD\\GAMEDATA\\GOBS\\VOICE.LAB", Arc::from(&b"new"[..]));
        match vfs.resolve("V:\\CD\\gamedata\\gobs\\voice.lab") {
            Resolved::Virtual(Entry {
                node: Node::File(FileData::Memory(m)),
                ..
            }) => assert_eq!(&m[..], b"new"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn memory_overlay() {
        let mut vfs = sample();
        vfs.add_memory_file("V:\\TPM\\GOBS\\BIG.LAB", Arc::from(&b"LABN"[..]));
        match vfs.resolve("gobs\\big.lab") {
            Resolved::Virtual(Entry {
                node: Node::File(FileData::Memory(m)),
                path,
            }) => {
                assert_eq!(&m[..], b"LABN");
                assert_eq!(path, "V:\\TPM\\GOBS\\BIG.LAB");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn host_mounts() {
        let mut vfs = sample();
        vfs.mount_host("V:\\TPM\\SAVE", PathBuf::from("data/save"));
        vfs.mount_host("V:\\TPM\\obi.ini", PathBuf::from("data/obi.ini"));
        match vfs.resolve(".\\save\\Zanzi01.sav") {
            Resolved::Host(p) => assert_eq!(p, PathBuf::from("data/save").join("Zanzi01.sav")),
            other => panic!("{other:?}"),
        }
        match vfs.resolve(".\\OBI.INI") {
            Resolved::Host(p) => assert_eq!(p, PathBuf::from("data/obi.ini")),
            other => panic!("{other:?}"),
        }
        assert_eq!(vfs.mounts_in("V:\\TPM").len(), 2);
    }

    #[test]
    fn missing_and_outside() {
        let vfs = sample();
        assert!(matches!(
            vfs.resolve("debug.log"),
            Resolved::Missing {
                parent_exists: true,
                ..
            }
        ));
        assert!(matches!(
            vfs.resolve("nodir\\x.txt"),
            Resolved::Missing {
                parent_exists: false,
                ..
            }
        ));
        match vfs.resolve("C:\\Windows\\System32\\dsound.dll") {
            Resolved::Outside(p) => assert_eq!(p, "C:\\Windows\\System32\\dsound.dll"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn list_directories() {
        let vfs = sample();
        let names: Vec<_> = vfs
            .list_dir("V:\\TPM")
            .iter()
            .map(|e| e.name().to_owned())
            .collect();
        assert_eq!(names, ["BIN", "GOBS", "LEVEL", "MSS32.DLL", "WMAIN.EXE"]);
        let names: Vec<_> = vfs
            .list_dir("V:\\CD")
            .iter()
            .map(|e| e.name().to_owned())
            .collect();
        assert_eq!(names, ["GAMEDATA", "TPM.EXE"]);
        assert!(vfs.list_dir("V:\\TPM\\NOPE").is_empty());
    }
}
