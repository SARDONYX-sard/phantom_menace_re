//! Hand-off between the game thread and the eframe window: the latest frame
//! and the game's state. The DirectDraw HLE publishes frames here.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// One presented frame, RGBA8.
#[derive(Default)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameState {
    /// No game started yet (waiting for a disc image or for Play).
    Idle,
    Preparing,
    Running,
    Exited(u32),
    Failed(String),
}

/// A frame the GPU renderer drew, in a texture of the window's device.
#[derive(Clone)]
pub struct GpuFrame {
    /// Internal rendering multiplier of this particular texture.
    pub render_scale: usize,
    /// Changes when the texture behind `view` is replaced.
    pub id: u64,
    pub view: eframe::wgpu::TextureView,
    pub width: usize,
    pub height: usize,
}

struct Shared {
    frame: Option<Arc<Frame>>,
    spare: Option<Arc<Frame>>,
    gpu_frame: Option<GpuFrame>,
    /// The latest frame came from the GPU renderer.
    gpu_latest: bool,
    state: GameState,
    repaint: Option<eframe::egui::Context>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    frame: None,
    spare: None,
    gpu_frame: None,
    gpu_latest: false,
    state: GameState::Idle,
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

/// Asks the window to draw again soon.
pub fn wake_window() {
    request_repaint(&lock());
}

/// Called once by the window so publishers can wake it.
pub fn set_repaint_context(ctx: eframe::egui::Context) {
    lock().repaint = Some(ctx);
}

/// Where game-thread time goes, logged every few seconds.
pub mod perf {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    pub static RASTER_NS: AtomicU64 = AtomicU64::new(0);
    pub static CLEAR_NS: AtomicU64 = AtomicU64::new(0);
    pub static PRESENT_NS: AtomicU64 = AtomicU64::new(0);
    pub static READBACK_NS: AtomicU64 = AtomicU64::new(0);
    pub static DRAWS: AtomicU64 = AtomicU64::new(0);
    pub static FILL_NS: AtomicU64 = AtomicU64::new(0);
    /// The thread that rasterizes (set on the first draw).
    pub static DRAW_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    pub static TRIS: AtomicU64 = AtomicU64::new(0);
    pub static BOX_PX: AtomicU64 = AtomicU64::new(0);
    pub static IN_PX: AtomicU64 = AtomicU64::new(0);

    static WINDOW: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

    /// Operations on render targets this frame, one letter each (runs
    /// collapsed): D draw, C clear, B blt into, b bltfast into, f fill,
    /// L lock, s used as a blt source, F flip.
    static OPS: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

    pub fn op(letter: char) {
        let mut ops = OPS.lock().unwrap_or_else(|e| e.into_inner());
        let current = &mut ops.0;
        if current.len() < 4000 {
            let last = current.trim_end_matches('+').chars().next_back();
            if last != Some(letter) {
                current.push(letter);
            } else if !current.ends_with('+') {
                current.push('+');
            }
        }
        if letter == 'F' {
            let finished = std::mem::take(&mut ops.0);
            ops.1 = finished;
        }
    }

    pub fn add(counter: &AtomicU64, since: Instant) {
        let ns = u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX);
        counter.fetch_add(ns, Ordering::Relaxed);
    }

    /// Called per published frame; logs a summary every 5 seconds.
    pub(super) fn frame(serial: u64) {
        let mut window = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let (since, first) = *window.get_or_insert((Instant::now(), serial));
        let elapsed = since.elapsed().as_secs_f64();
        if elapsed < 5.0 {
            return;
        }
        let frames = serial.saturating_sub(first).max(1);
        #[cfg(feature = "heap-profile")]
        super::super::heap::report(frames);
        let per = |c: &AtomicU64| {
            c.swap(0, Ordering::Relaxed)
                .checked_div(frames)
                .unwrap_or(0)
        };
        let ms = |c: &AtomicU64| c.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames as f64;
        super::super::log::log!(
            "perf: {:.1} fps, per frame: raster {:.1} ms (fill {:.1}), clear {:.1} ms, present {:.1} ms, read back {:.1} ms, {} draws, {} tris, {} box px, {} inside px",
            frames as f64 / elapsed,
            ms(&RASTER_NS),
            ms(&FILL_NS),
            ms(&CLEAR_NS),
            ms(&PRESENT_NS),
            ms(&READBACK_NS),
            per(&DRAWS),
            per(&TRIS),
            per(&BOX_PX),
            per(&IN_PX)
        );
        let ops = OPS.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
        super::super::log::log!("perf: last frame ops: {ops}");
        if let Some(clock) = super::super::tweaks::game_clock() {
            super::super::log::log!("perf: game clock {clock:.2} s");
        }
        *window = Some((Instant::now(), serial));
    }
}

/// A private back buffer. Readers may still hold the previous frame.
pub fn next_frame() -> Arc<Frame> {
    lock()
        .spare
        .take()
        .filter(|f| Arc::strong_count(f) == 1)
        .unwrap_or_default()
}

/// Publishes a frame (game thread).
pub fn publish(frame: impl Into<Arc<Frame>>) {
    let serial = FRAME_SERIAL.load(Ordering::Relaxed);
    perf::frame(serial);
    let mut shared = lock();
    shared.spare = shared.frame.replace(frame.into());
    super::bridge::subtitles::publish();
    shared.gpu_latest = false;
    FRAME_SERIAL.fetch_add(1, Ordering::Release);
    request_repaint(&shared);
}

/// Publishes a frame drawn by the GPU renderer (game thread).
pub fn publish_gpu(frame: GpuFrame) {
    let serial = FRAME_SERIAL.load(Ordering::Relaxed);
    perf::frame(serial);
    let mut shared = lock();
    shared.gpu_frame = Some(frame);
    super::bridge::subtitles::publish();
    shared.gpu_latest = true;
    FRAME_SERIAL.fetch_add(1, Ordering::Release);
    request_repaint(&shared);
}

/// The latest GPU frame, when the latest frame came from the GPU.
pub fn latest_gpu_frame() -> Option<GpuFrame> {
    let shared = lock();
    if shared.gpu_latest {
        shared.gpu_frame.clone()
    } else {
        None
    }
}

pub fn set_state(state: GameState) {
    let mut shared = lock();
    shared.state = state;
    request_repaint(&shared);
}

pub fn state() -> GameState {
    lock().state.clone()
}

/// Whether the game is held at its next Flip.
static PAUSED: Mutex<bool> = Mutex::new(false);
static RESUMED: std::sync::Condvar = std::sync::Condvar::new();

/// Pauses or resumes the game. The game stops at its next Flip and its
/// sound is muted until it resumes.
pub fn set_paused(paused: bool) {
    *PAUSED.lock().unwrap_or_else(|e| e.into_inner()) = paused;
    super::dsound::set_paused(paused);
    if !paused {
        RESUMED.notify_all();
    }
    super::log::log!("{}", if paused { "paused" } else { "resumed" });
    request_repaint(&lock());
}

pub fn paused() -> bool {
    *PAUSED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by the game thread at every Flip: waits while paused.
pub fn pause_point() {
    let mut paused = PAUSED.lock().unwrap_or_else(|e| e.into_inner());
    while *paused {
        paused = RESUMED.wait(paused).unwrap_or_else(|e| e.into_inner());
    }
}

pub fn frame_serial() -> u64 {
    FRAME_SERIAL.load(Ordering::Acquire)
}

/// The latest frame, if one was published.
pub fn latest_frame() -> Option<Arc<Frame>> {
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
