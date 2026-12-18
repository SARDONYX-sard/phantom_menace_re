//! Read-only parser for 32-bit PE images (PE32, i386).
//!
//! Parses the headers, sections, imports, exports and base relocations that
//! the recompiler needs. All offsets are bounds-checked, so truncated or
//! malformed input yields an [`Error`] instead of a panic.

use std::fmt;

pub const MACHINE_I386: u16 = 0x014C;
const PE32_MAGIC: u16 = 0x010B;

const DIR_EXPORT: usize = 0;
const DIR_IMPORT: usize = 1;
const DIR_BASERELOC: usize = 5;

const RELOC_ABSOLUTE: u16 = 0;
const RELOC_HIGHLOW: u16 = 3;

/// Sanity limits for counts read from the file.
const MAX_SECTIONS: u16 = 96;
const MAX_EXPORTS: u32 = 65_536;
const MAX_STRING: usize = 4096;
const MAX_IMAGE_SIZE: u32 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A read went past the end of the file.
    Truncated(&'static str),
    /// A structure has an invalid value.
    Invalid(&'static str),
    /// A valid PE feature that this parser does not handle.
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(what) => write!(f, "truncated PE: {what}"),
            Self::Invalid(what) => write!(f, "invalid PE: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported PE feature: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

impl Section {
    pub const CODE: u32 = 0x0000_0020;
    pub const EXECUTE: u32 = 0x2000_0000;
    pub const WRITE: u32 = 0x8000_0000;

    pub fn is_executable(&self) -> bool {
        self.characteristics & (Self::CODE | Self::EXECUTE) != 0
    }

    /// Size occupied in memory (the larger of virtual and raw size).
    pub fn mapped_size(&self) -> u32 {
        self.virtual_size.max(self.raw_size)
    }

    fn contains_rva(&self, rva: u32) -> bool {
        rva.checked_sub(self.virtual_address)
            .is_some_and(|delta| delta < self.mapped_size())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportName {
    Name { hint: u16, name: String },
    Ordinal(u16),
}

impl fmt::Display for ImportName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name { name, .. } => f.write_str(name),
            Self::Ordinal(n) => write!(f, "#{n}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub name: ImportName,
    /// RVA of the IAT slot the loader fills with the target address.
    pub iat_rva: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDll {
    pub dll: String,
    pub imports: Vec<Import>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub ordinal: u32,
    pub name: Option<String>,
    pub rva: u32,
    /// `DLL.Function` when the export forwards to another module.
    pub forwarder: Option<String>,
}

/// A parsed PE32 image borrowing the file bytes.
#[derive(Debug, Clone)]
pub struct PeImage<'a> {
    data: &'a [u8],
    pub machine: u16,
    pub timestamp: u32,
    pub characteristics: u16,
    pub entry_rva: u32,
    pub image_base: u32,
    pub section_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub sections: Vec<Section>,
    pub imports: Vec<ImportDll>,
    pub exports: Vec<Export>,
    /// RVAs of 32-bit absolute addresses the loader rebases (HIGHLOW).
    pub relocations: Vec<u32>,
}

impl<'a> PeImage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if slice(data, 0, 2, "DOS header")? != b"MZ" {
            return Err(Error::Invalid("missing MZ signature"));
        }
        let pe = usize_from(u32_at(data, 0x3C, "e_lfanew")?)?;
        if slice(data, pe, 4, "PE signature")? != b"PE\0\0" {
            return Err(Error::Invalid("missing PE signature"));
        }
        let coff = add(pe, 4)?;
        let machine = u16_at(data, coff, "COFF header")?;
        if machine != MACHINE_I386 {
            return Err(Error::Unsupported("machine other than i386"));
        }
        let section_count = u16_at(data, add(coff, 2)?, "COFF header")?;
        if section_count > MAX_SECTIONS {
            return Err(Error::Invalid("too many sections"));
        }
        let timestamp = u32_at(data, add(coff, 4)?, "COFF header")?;
        let optional_size = usize::from(u16_at(data, add(coff, 16)?, "COFF header")?);
        let characteristics = u16_at(data, add(coff, 18)?, "COFF header")?;

        let opt = add(coff, 20)?;
        if u16_at(data, opt, "optional header")? != PE32_MAGIC {
            return Err(Error::Unsupported("optional header other than PE32"));
        }
        let field =
            |offset: usize| -> Result<u32> { u32_at(data, add(opt, offset)?, "optional header") };
        let entry_rva = field(16)?;
        let image_base = field(28)?;
        let section_alignment = field(32)?;
        let size_of_image = field(56)?;
        let size_of_headers = field(60)?;
        let dir_count = field(92)?;
        let directory = |index: usize| -> Result<(u32, u32)> {
            if u32::try_from(index).is_ok_and(|i| i >= dir_count) {
                return Ok((0, 0));
            }
            let at = add(
                opt,
                add(
                    96,
                    index
                        .checked_mul(8)
                        .ok_or(Error::Invalid("directory index"))?,
                )?,
            )?;
            if add(at, 8)? > add(opt, optional_size)? {
                return Ok((0, 0));
            }
            Ok((
                u32_at(data, at, "data directory")?,
                u32_at(data, add(at, 4)?, "data directory")?,
            ))
        };

        let mut sections = Vec::with_capacity(usize::from(section_count));
        let table = add(opt, optional_size)?;
        for i in 0..usize::from(section_count) {
            let at = add(
                table,
                i.checked_mul(40).ok_or(Error::Invalid("section index"))?,
            )?;
            let header = slice(data, at, 40, "section header")?;
            let name_bytes = &header[..8];
            let name_len = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
            sections.push(Section {
                name: String::from_utf8_lossy(&name_bytes[..name_len]).into_owned(),
                virtual_size: le32(&header[8..12]),
                virtual_address: le32(&header[12..16]),
                raw_size: le32(&header[16..20]),
                raw_offset: le32(&header[20..24]),
                characteristics: le32(&header[36..40]),
            });
        }

        let mut image = Self {
            data,
            machine,
            timestamp,
            characteristics,
            entry_rva,
            image_base,
            section_alignment,
            size_of_image,
            size_of_headers,
            sections,
            imports: Vec::new(),
            exports: Vec::new(),
            relocations: Vec::new(),
        };
        let (import_rva, _) = directory(DIR_IMPORT)?;
        if import_rva != 0 {
            image.imports = image.parse_imports(import_rva)?;
        }
        let (export_rva, export_size) = directory(DIR_EXPORT)?;
        if export_rva != 0 {
            image.exports = image.parse_exports(export_rva, export_size)?;
        }
        let (reloc_rva, reloc_size) = directory(DIR_BASERELOC)?;
        if reloc_rva != 0 {
            image.relocations = image.parse_relocations(reloc_rva, reloc_size)?;
        }
        Ok(image)
    }

    /// The raw file bytes.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Section containing `rva`, if any.
    pub fn section_for_rva(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| s.contains_rva(rva))
    }

    /// File offset of `rva`, if it is backed by file data.
    pub fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        if rva < self.size_of_headers {
            return usize::try_from(rva).ok();
        }
        let section = self.section_for_rva(rva)?;
        let delta = rva.checked_sub(section.virtual_address)?;
        if delta >= section.raw_size {
            return None; // zero-filled tail
        }
        usize::try_from(section.raw_offset.checked_add(delta)?).ok()
    }

    /// File bytes from `rva` to the end of its section's raw data.
    pub fn bytes_at_rva(&self, rva: u32) -> Result<&'a [u8]> {
        let offset = self
            .rva_to_offset(rva)
            .ok_or(Error::Invalid("RVA not backed by file data"))?;
        let end = match self.section_for_rva(rva) {
            Some(s) => usize_from(s.raw_offset.saturating_add(s.raw_size))?,
            None => usize_from(self.size_of_headers)?,
        }
        .min(self.data.len());
        self.data
            .get(offset..end)
            .ok_or(Error::Truncated("RVA past end of file"))
    }

    /// Section raw data as stored in the file (may be shorter than mapped).
    pub fn section_data(&self, section: &Section) -> Result<&'a [u8]> {
        let start = usize_from(section.raw_offset)?;
        let len = usize_from(section.raw_size)?;
        let end = add(start, len)?.min(self.data.len());
        self.data
            .get(start..end)
            .ok_or(Error::Truncated("section data"))
    }

    /// Builds the in-memory view the Windows loader would create at the
    /// preferred base: headers and sections copied, the rest zero.
    pub fn map(&self) -> Result<Vec<u8>> {
        if self.size_of_image > MAX_IMAGE_SIZE {
            return Err(Error::Invalid("SizeOfImage too large"));
        }
        let size = usize_from(self.size_of_image)?;
        let mut image = vec![0u8; size];
        let headers = usize_from(self.size_of_headers)?
            .min(size)
            .min(self.data.len());
        image[..headers].copy_from_slice(&self.data[..headers]);
        for section in &self.sections {
            let raw = self.section_data(section)?;
            let raw = &raw[..raw.len().min(usize_from(section.mapped_size())?)];
            let start = usize_from(section.virtual_address)?;
            let dest = image
                .get_mut(start..add(start, raw.len())?)
                .ok_or(Error::Invalid("section outside SizeOfImage"))?;
            dest.copy_from_slice(raw);
        }
        Ok(image)
    }

    /// Applies the base relocations to an image mapped by [`Self::map`] (or
    /// copied from it) so that it can run at `new_base`. Addresses wrap like
    /// the Windows loader's 32-bit arithmetic.
    pub fn relocate(&self, image: &mut [u8], new_base: u32) -> Result<()> {
        let delta = new_base.wrapping_sub(self.image_base);
        if delta == 0 {
            return Ok(());
        }
        for &rva in &self.relocations {
            let at = usize_from(rva)?;
            let slot = image
                .get_mut(at..add(at, 4)?)
                .ok_or(Error::Invalid("relocation outside image"))?;
            let value = le32(slot).wrapping_add(delta);
            slot.copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    /// Finds an export by name.
    pub fn export_by_name(&self, name: &str) -> Option<&Export> {
        self.exports
            .iter()
            .find(|e| e.name.as_deref() == Some(name))
    }

    /// Finds an export by ordinal.
    pub fn export_by_ordinal(&self, ordinal: u32) -> Option<&Export> {
        self.exports.iter().find(|e| e.ordinal == ordinal)
    }

    fn u32_rva(&self, rva: u32, what: &'static str) -> Result<u32> {
        let bytes = self.bytes_at_rva(rva).map_err(|_| Error::Truncated(what))?;
        bytes.get(..4).map(le32).ok_or(Error::Truncated(what))
    }

    fn u16_rva(&self, rva: u32, what: &'static str) -> Result<u16> {
        let bytes = self.bytes_at_rva(rva).map_err(|_| Error::Truncated(what))?;
        bytes
            .get(..2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or(Error::Truncated(what))
    }

    fn string_rva(&self, rva: u32, what: &'static str) -> Result<String> {
        let bytes = self.bytes_at_rva(rva).map_err(|_| Error::Truncated(what))?;
        let bytes = &bytes[..bytes.len().min(MAX_STRING)];
        let len = bytes
            .iter()
            .position(|&b| b == 0)
            .ok_or(Error::Truncated(what))?;
        Ok(String::from_utf8_lossy(&bytes[..len]).into_owned())
    }

    fn parse_imports(&self, dir_rva: u32) -> Result<Vec<ImportDll>> {
        let mut dlls = Vec::new();
        for index in 0u32.. {
            let desc = rva_add(
                dir_rva,
                index
                    .checked_mul(20)
                    .ok_or(Error::Invalid("import index"))?,
            )?;
            let lookup = self.u32_rva(desc, "import descriptor")?;
            let name_rva = self.u32_rva(rva_add(desc, 12)?, "import descriptor")?;
            let iat = self.u32_rva(rva_add(desc, 16)?, "import descriptor")?;
            if name_rva == 0 && iat == 0 {
                break;
            }
            let dll = self.string_rva(name_rva, "import DLL name")?;
            let table = if lookup != 0 { lookup } else { iat };
            let mut imports = Vec::new();
            for slot in 0u32.. {
                let delta = slot
                    .checked_mul(4)
                    .ok_or(Error::Invalid("import thunk index"))?;
                let thunk = self.u32_rva(rva_add(table, delta)?, "import thunk")?;
                if thunk == 0 {
                    break;
                }
                let name = if thunk & 0x8000_0000 != 0 {
                    let [lo, hi, ..] = thunk.to_le_bytes();
                    ImportName::Ordinal(u16::from_le_bytes([lo, hi]))
                } else {
                    ImportName::Name {
                        hint: self.u16_rva(thunk, "import hint")?,
                        name: self.string_rva(rva_add(thunk, 2)?, "import name")?,
                    }
                };
                imports.push(Import {
                    name,
                    iat_rva: rva_add(iat, delta)?,
                });
            }
            dlls.push(ImportDll { dll, imports });
        }
        Ok(dlls)
    }

    fn parse_exports(&self, dir_rva: u32, dir_size: u32) -> Result<Vec<Export>> {
        let field = |offset: u32| self.u32_rva(rva_add(dir_rva, offset)?, "export directory");
        let base = field(16)?;
        let function_count = field(20)?;
        let name_count = field(24)?;
        let functions = field(28)?;
        let names = field(32)?;
        let ordinals = field(36)?;
        if function_count > MAX_EXPORTS || name_count > MAX_EXPORTS {
            return Err(Error::Invalid("too many exports"));
        }

        let mut exports = Vec::new();
        for index in 0..function_count {
            let rva = self.u32_rva(
                rva_add(functions, index.saturating_mul(4))?,
                "export address",
            )?;
            if rva == 0 {
                continue;
            }
            let in_directory = rva.checked_sub(dir_rva).is_some_and(|d| d < dir_size);
            let forwarder = if in_directory {
                Some(self.string_rva(rva, "export forwarder")?)
            } else {
                None
            };
            exports.push(Export {
                ordinal: base
                    .checked_add(index)
                    .ok_or(Error::Invalid("export ordinal overflow"))?,
                name: None,
                rva,
                forwarder,
            });
        }
        for index in 0..name_count {
            let name_rva = self.u32_rva(rva_add(names, index.saturating_mul(4))?, "export name")?;
            let slot = self.u16_rva(
                rva_add(ordinals, index.saturating_mul(2))?,
                "export ordinal",
            )?;
            let ordinal = base
                .checked_add(u32::from(slot))
                .ok_or(Error::Invalid("export ordinal overflow"))?;
            let name = self.string_rva(name_rva, "export name")?;
            let export = exports
                .iter_mut()
                .find(|e| e.ordinal == ordinal)
                .ok_or(Error::Invalid("export name refers to missing function"))?;
            export.name = Some(name);
        }
        Ok(exports)
    }

    fn parse_relocations(&self, dir_rva: u32, dir_size: u32) -> Result<Vec<u32>> {
        let mut relocations = Vec::new();
        let mut offset = 0u32;
        while offset < dir_size {
            let block = rva_add(dir_rva, offset)?;
            let page = self.u32_rva(block, "relocation block")?;
            let size = self.u32_rva(rva_add(block, 4)?, "relocation block")?;
            if size < 8 || size % 2 != 0 {
                return Err(Error::Invalid("relocation block size"));
            }
            for entry_offset in (8..size).step_by(2) {
                let entry = self.u16_rva(rva_add(block, entry_offset)?, "relocation entry")?;
                match entry >> 12 {
                    RELOC_ABSOLUTE => {}
                    RELOC_HIGHLOW => relocations.push(rva_add(page, u32::from(entry & 0x0FFF))?),
                    _ => return Err(Error::Unsupported("relocation type other than HIGHLOW")),
                }
            }
            offset = offset
                .checked_add(size)
                .ok_or(Error::Invalid("relocation offset overflow"))?;
        }
        Ok(relocations)
    }
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn slice<'d>(data: &'d [u8], offset: usize, len: usize, what: &'static str) -> Result<&'d [u8]> {
    data.get(offset..add(offset, len)?)
        .ok_or(Error::Truncated(what))
}

fn u16_at(data: &[u8], offset: usize, what: &'static str) -> Result<u16> {
    slice(data, offset, 2, what).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], offset: usize, what: &'static str) -> Result<u32> {
    slice(data, offset, 4, what).map(le32)
}

fn add(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b).ok_or(Error::Invalid("offset overflow"))
}

fn rva_add(rva: u32, delta: u32) -> Result<u32> {
    rva.checked_add(delta).ok_or(Error::Invalid("RVA overflow"))
}

fn usize_from(value: u32) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::Invalid("value does not fit usize"))
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    fn put16(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_str(b: &mut [u8], at: usize, s: &str) {
        b[at..at + s.len()].copy_from_slice(s.as_bytes());
    }

    const RDATA_FILE: usize = 0x600;
    const RDATA_RVA: u32 = 0x2000;

    /// Minimal DLL: `.text` at RVA 0x1000, `.rdata` at RVA 0x2000 holding the
    /// import, export and relocation tables.
    fn build_dll() -> Vec<u8> {
        let mut f = vec![0u8; 0xA00];
        put_str(&mut f, 0, "MZ");
        put32(&mut f, 0x3C, 0x80);
        put_str(&mut f, 0x80, "PE\0\0");
        let coff = 0x84;
        put16(&mut f, coff, MACHINE_I386);
        put16(&mut f, coff + 2, 2);
        put32(&mut f, coff + 4, 0x3762_0000);
        put16(&mut f, coff + 16, 0xE0);
        put16(&mut f, coff + 18, 0x2102);
        let opt = coff + 20;
        put16(&mut f, opt, PE32_MAGIC);
        put32(&mut f, opt + 16, 0x1000);
        put32(&mut f, opt + 28, 0x1000_0000);
        put32(&mut f, opt + 32, 0x1000);
        put32(&mut f, opt + 36, 0x200);
        put32(&mut f, opt + 56, 0x3000);
        put32(&mut f, opt + 60, 0x400);
        put32(&mut f, opt + 92, 16);
        let dirs = opt + 96;
        put32(&mut f, dirs, 0x2100); // export
        put32(&mut f, dirs + 4, 0x100);
        put32(&mut f, dirs + 8, 0x2000); // import
        put32(&mut f, dirs + 12, 0x28);
        put32(&mut f, dirs + 40, 0x2200); // basereloc
        put32(&mut f, dirs + 44, 16);

        let sec = opt + 0xE0;
        put_str(&mut f, sec, ".text");
        put32(&mut f, sec + 8, 0x180);
        put32(&mut f, sec + 12, 0x1000);
        put32(&mut f, sec + 16, 0x200);
        put32(&mut f, sec + 20, 0x400);
        put32(
            &mut f,
            sec + 36,
            Section::CODE | Section::EXECUTE | 0x4000_0000,
        );
        let sec = sec + 40;
        put_str(&mut f, sec, ".rdata");
        put32(&mut f, sec + 8, 0x400);
        put32(&mut f, sec + 12, RDATA_RVA);
        put32(&mut f, sec + 16, 0x400);
        put32(&mut f, sec + 20, RDATA_FILE as u32);
        put32(&mut f, sec + 36, 0x4000_0040);

        f[0x410] = 0xC3; // ret at RVA 0x1010

        let r = |rva: u32| RDATA_FILE + (rva - RDATA_RVA) as usize;
        // Imports.
        put32(&mut f, r(0x2000), 0x2040);
        put32(&mut f, r(0x200C), 0x2080);
        put32(&mut f, r(0x2010), 0x2060);
        for table in [0x2040, 0x2060] {
            put32(&mut f, r(table), 0x20A0);
            put32(&mut f, r(table + 4), 0x8000_0005);
        }
        put_str(&mut f, r(0x2080), "KERNEL32.dll");
        put16(&mut f, r(0x20A0), 0x10);
        put_str(&mut f, r(0x20A2), "ExitProcess");
        // Exports.
        put32(&mut f, r(0x210C), 0x2180);
        put32(&mut f, r(0x2110), 1);
        put32(&mut f, r(0x2114), 2);
        put32(&mut f, r(0x2118), 1);
        put32(&mut f, r(0x211C), 0x2140);
        put32(&mut f, r(0x2120), 0x2150);
        put32(&mut f, r(0x2124), 0x2160);
        put32(&mut f, r(0x2140), 0x1010);
        put32(&mut f, r(0x2144), 0x2190);
        put32(&mut f, r(0x2150), 0x2170);
        put16(&mut f, r(0x2160), 0);
        put_str(&mut f, r(0x2170), "Start");
        put_str(&mut f, r(0x2180), "test.dll");
        put_str(&mut f, r(0x2190), "OTHER.Func");
        // Relocations: one block for page 0x1000.
        put32(&mut f, r(0x2200), 0x1000);
        put32(&mut f, r(0x2204), 16);
        put16(&mut f, r(0x2208), 0x3004);
        put16(&mut f, r(0x220A), 0x3010);
        f
    }

    #[test]
    fn parses_headers_and_sections() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        assert_eq!(pe.machine, MACHINE_I386);
        assert_eq!(pe.timestamp, 0x3762_0000);
        assert_eq!(pe.entry_rva, 0x1000);
        assert_eq!(pe.image_base, 0x1000_0000);
        assert_eq!(pe.size_of_image, 0x3000);
        let names: Vec<_> = pe.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [".text", ".rdata"]);
        assert!(pe.sections[0].is_executable());
        assert!(!pe.sections[1].is_executable());
        assert_eq!(pe.rva_to_offset(0x1010), Some(0x410));
        assert_eq!(pe.rva_to_offset(0x2FFF), None);
        assert_eq!(pe.section_for_rva(0x2FFF).map(|s| s.name.as_str()), None);
    }

    #[test]
    fn parses_imports() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        assert_eq!(pe.imports.len(), 1);
        let dll = &pe.imports[0];
        assert_eq!(dll.dll, "KERNEL32.dll");
        assert_eq!(
            dll.imports,
            [
                Import {
                    name: ImportName::Name {
                        hint: 0x10,
                        name: "ExitProcess".into()
                    },
                    iat_rva: 0x2060,
                },
                Import {
                    name: ImportName::Ordinal(5),
                    iat_rva: 0x2064
                },
            ]
        );
    }

    #[test]
    fn parses_exports_and_forwarders() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        assert_eq!(
            pe.exports,
            [
                Export {
                    ordinal: 1,
                    name: Some("Start".into()),
                    rva: 0x1010,
                    forwarder: None
                },
                Export {
                    ordinal: 2,
                    name: None,
                    rva: 0x2190,
                    forwarder: Some("OTHER.Func".into())
                },
            ]
        );
    }

    #[test]
    fn parses_relocations() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        assert_eq!(pe.relocations, [0x1004, 0x1010]);
    }

    #[test]
    fn maps_image() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        let image = pe.map().unwrap();
        assert_eq!(image.len(), 0x3000);
        assert_eq!(&image[..2], b"MZ");
        assert_eq!(image[0x1010], 0xC3);
        assert_eq!(&image[0x2170..0x2175], b"Start");
    }

    #[test]
    fn relocates_to_new_base() {
        let mut file = build_dll();
        put32(&mut file, 0x404, 0x1000_2000); // absolute address at RVA 0x1004
        let pe = PeImage::parse(&file).unwrap();
        let mut image = pe.map().unwrap();
        pe.relocate(&mut image, 0x2000_0000).unwrap();
        assert_eq!(&image[0x1004..0x1008], &0x2000_2000u32.to_le_bytes());
    }

    #[test]
    fn export_lookup() {
        let file = build_dll();
        let pe = PeImage::parse(&file).unwrap();
        assert_eq!(pe.export_by_name("Start").map(|e| e.rva), Some(0x1010));
        assert_eq!(
            pe.export_by_ordinal(2).and_then(|e| e.forwarder.as_deref()),
            Some("OTHER.Func")
        );
        assert!(pe.export_by_name("Nope").is_none());
    }

    #[test]
    fn every_truncation_errors_without_panic() {
        let file = build_dll();
        for len in 0..file.len() {
            let _ = PeImage::parse(&file[..len]);
        }
        assert!(PeImage::parse(&file[..0x100]).is_err());
    }

    #[test]
    fn corrupted_bytes_never_panic() {
        let base = build_dll();
        for at in 0..base.len() {
            for value in [0x00, 0x7F, 0xFF] {
                let mut file = base.clone();
                file[at] = value;
                let _ = PeImage::parse(&file);
            }
        }
    }

    #[test]
    fn rejects_unknown_relocation_type() {
        let mut file = build_dll();
        put16(&mut file, RDATA_FILE + 0x20A, 0xA010);
        assert_eq!(
            PeImage::parse(&file).unwrap_err(),
            Error::Unsupported("relocation type other than HIGHLOW")
        );
    }

    #[test]
    fn rejects_non_i386() {
        let mut file = build_dll();
        put16(&mut file, 0x84, 0x8664);
        assert!(matches!(PeImage::parse(&file), Err(Error::Unsupported(_))));
    }
}
