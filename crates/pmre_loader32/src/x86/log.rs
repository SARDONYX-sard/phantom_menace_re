//! Log file plus stderr echo. Lines carry the elapsed time and thread id.

use std::cell::Cell;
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
/// Held for the whole of [`write`], so a thread that suspends another can
/// make sure the target is not inside the logger (see [`quiesce`]).
static GATE: Mutex<()> = Mutex::new(());

thread_local! {
    /// Non-zero while this thread keeps another thread suspended: logging
    /// could then wait on a lock the suspended thread holds.
    static QUIET: Cell<u32> = const { Cell::new(0) };
}

/// Takes the logger's lock; while it is held no thread is inside [`write`].
pub fn quiesce() -> std::sync::MutexGuard<'static, ()> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Marks that the calling thread suspended (`+1`) or resumed (`-1`) a thread.
pub fn adjust_quiet(suspended: bool) {
    QUIET.with(|q| {
        q.set(if suspended {
            q.get().saturating_add(1)
        } else {
            q.get().saturating_sub(1)
        });
    });
}

/// Whether the calling thread must not log now.
pub fn is_quiet() -> bool {
    QUIET.with(Cell::get) > 0
}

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
    if is_quiet() {
        return;
    }
    let _gate = quiesce();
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
