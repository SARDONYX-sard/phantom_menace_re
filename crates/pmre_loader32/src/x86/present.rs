//! Hand-off between the game thread and the eframe window: the latest frame
//! and the game's state. The DirectDraw HLE publishes frames here.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// One presented frame, RGBA8.
#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameState {
    Preparing,
    Running,
    Exited(u32),
    Failed(String),
}

struct Shared {
    frame: Option<Frame>,
    state: GameState,
    repaint: Option<eframe::egui::Context>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    frame: None,
    state: GameState::Preparing,
    repaint: None,
});
/// Increments with every published frame.
static FRAME_SERIAL: AtomicU64 = AtomicU64::new(0);

fn lock() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

fn request_repaint(shared: &Shared) {
    if let Some(ctx) = &shared.repaint {
        ctx.request_repaint();
    }
}

/// Called once by the window so publishers can wake it.
pub fn set_repaint_context(ctx: eframe::egui::Context) {
    lock().repaint = Some(ctx);
}

/// Publishes a frame (game thread).
pub fn publish(frame: Frame) {
    let mut shared = lock();
    shared.frame = Some(frame);
    FRAME_SERIAL.fetch_add(1, Ordering::Release);
    request_repaint(&shared);
}

pub fn set_state(state: GameState) {
    let mut shared = lock();
    shared.state = state;
    request_repaint(&shared);
}

pub fn state() -> GameState {
    lock().state.clone()
}

pub fn frame_serial() -> u64 {
    FRAME_SERIAL.load(Ordering::Acquire)
}

/// The latest frame, if one was published.
pub fn latest_frame() -> Option<Frame> {
    lock().frame.clone()
}

static GAME_THREAD: AtomicU32 = AtomicU32::new(0);

/// Records the calling thread as the game's main thread.
pub fn mark_game_thread() {
    // SAFETY: GetCurrentThreadId has no preconditions.
    GAME_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
}

/// Whether the calling thread is the game's main thread.
pub fn on_game_thread() -> bool {
    // SAFETY: GetCurrentThreadId has no preconditions.
    GAME_THREAD.load(Ordering::Relaxed) == unsafe { GetCurrentThreadId() }
}
