//! Log file plus stderr echo. Lines carry the elapsed time and thread id.

use std::collections::VecDeque;
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

static START: OnceLock<Instant> = OnceLock::new();
static FILE: OnceLock<Mutex<File>> = OnceLock::new();
/// Recent lines for the window.
static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const RECENT_LINES: usize = 400;

pub fn init(path: &Path) -> std::io::Result<()> {
    START.get_or_init(Instant::now);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = File::create(path)?;
    let _ = FILE.set(Mutex::new(file));
    Ok(())
}

pub fn write(args: fmt::Arguments<'_>) {
    let elapsed = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread = unsafe { GetCurrentThreadId() };
    let line = format!("[{elapsed:9.3}] [{thread:5}] {args}\n");
    eprint!("{line}");
    {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        if recent.len() >= RECENT_LINES {
            recent.pop_front();
        }
        recent.push_back(line.trim_end().to_owned());
    }
    if let Some(file) = FILE.get() {
        let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

/// The most recent log lines, oldest first.
pub fn recent_lines() -> Vec<String> {
    RECENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

macro_rules! log {
    ($($arg:tt)*) => {
        $crate::x86::log::write(format_args!($($arg)*))
    };
}
pub(crate) use log;
