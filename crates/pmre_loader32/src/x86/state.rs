//! Process-wide state shared by the hooks.

use std::ffi::CString;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::sync::OnceLock;

use pmre_image::SECTOR_SIZE;
use pmre_vfs::registry::Registry;
use pmre_vfs::{FileData, Vfs};

pub struct State {
    pub vfs: Vfs,
    pub registry: Registry,
    /// The disc image, read with positioned reads (thread-safe).
    pub iso: File,
    /// What `GetCommandLineA` returns.
    pub command_line: CString,
    /// Virtual path of the game executable.
    pub exe_path: String,
}

static STATE: OnceLock<State> = OnceLock::new();

pub fn init(state: State) {
    let _ = STATE.set(state);
}

/// The state; hooks only run after [`init`].
pub fn get() -> &'static State {
    STATE.get().expect("loader state used before init")
}

/// Reads virtual file data at `offset`. Returns the number of bytes read.
pub fn read_at(data: &FileData, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    let len = data.len();
    if offset >= len {
        return Ok(0);
    }
    let available = usize::try_from(len.saturating_sub(offset)).unwrap_or(usize::MAX);
    let n = buf.len().min(available);
    match data {
        FileData::Memory(bytes) => {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            buf[..n].copy_from_slice(&bytes[start..start.saturating_add(n)]);
            Ok(n)
        }
        FileData::Disc(file) => {
            let base = u64::from(file.extent).saturating_mul(u64::from(SECTOR_SIZE));
            let mut done = 0usize;
            while done < n {
                let at = base.saturating_add(offset).saturating_add(done as u64);
                let read = get().iso.seek_read(&mut buf[done..n], at)?;
                if read == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                done = done.saturating_add(read);
            }
            Ok(n)
        }
    }
}

/// Reads a whole virtual file.
pub fn read_all(data: &FileData) -> std::io::Result<Vec<u8>> {
    let len = usize::try_from(data.len()).map_err(|_| std::io::ErrorKind::OutOfMemory)?;
    let mut buf = vec![0u8; len];
    let n = read_at(data, 0, &mut buf)?;
    buf.truncate(n);
    Ok(buf)
}
