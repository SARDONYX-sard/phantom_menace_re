//! Capture the Japanese dialogue renderer's final CP932 lines before rasterization.
use super::{get, va};
use eframe::egui::{self, Color32};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

static FONT: AtomicBool = AtomicBool::new(false);
static GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn font_changed(available: bool) {
    FONT.store(available, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}
pub fn enable(value: bool) {
    ENABLED.store(value && FONT.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[derive(Default)]
struct Line {
    raw: Vec<u8>,
    text: String,
    x: f32,
    y: f32,
    selected: bool,
    layout: Option<([f32; 3], u32, Arc<egui::Galley>)>,
}

#[derive(Default)]
pub struct Frame {
    fresh: bool,
    lines: Vec<Line>,
    used: usize,
    width: f32,
    height: f32,
}
static DISPLAY: Mutex<Frame> = Mutex::new(Frame {
    fresh: false,
    lines: Vec::new(),
    used: 0,
    width: 0.,
    height: 0.,
});
thread_local! {
    static NEXT: RefCell<Frame> = RefCell::default();
    // Latch one decision for the shadow, optional red selection border and text.
    static ACTIVE: Cell<bool> = const {Cell::new(false)};
    static SELECTED: Cell<bool> = const {Cell::new(false)};
}

pub(super) extern "C" fn shadow(text: u32, x: u32, y: u32) -> u32 {
    let active = ENABLED.load(Ordering::Relaxed) && text == va(0x884840);
    ACTIVE.set(active);
    SELECTED.set(false);
    if active {
        0
    } else {
        invoke!(0x46b255, text, x, y)
    }
}

pub(super) extern "C" fn border(text: u32, x: u32, y: u32) -> u32 {
    if ACTIVE.get() {
        SELECTED.set(true);
        0
    } else {
        invoke!(0x46b255, text, x, y)
    }
}

pub(super) extern "C" fn foreground(text: u32, x: u32, y: u32) -> u32 {
    if !ACTIVE.replace(false) || text != va(0x884840) {
        return invoke!(0x46b255, text, x, y);
    }
    // SAFETY: this verified call passes the same NUL-terminated line buffer
    // as the shadow. Copy it before the next line overwrites it.
    let bytes = unsafe { std::ffi::CStr::from_ptr(text as *const i8) }.to_bytes();
    NEXT.with_borrow_mut(|frame| {
        frame.width = get(0x6d89d4) as f32;
        frame.height = get(0x6d89ec) as f32;
        if frame.used == frame.lines.len() {
            frame.lines.push(Line::default());
        }
        let line = &mut frame.lines[frame.used];
        frame.used = frame.used.saturating_add(1);
        line.x = f32::from_bits(x);
        // The native y includes the font's baseline offset. Rows use a
        // fixed 18-unit pitch even when a larger sprite font is selected.
        line.y = f32::from_bits(y) - invoke!(0x46b656) as f32 + 8.;
        line.selected = SELECTED.get();
        if line.raw != bytes {
            line.raw.clear();
            line.raw.extend_from_slice(bytes);
            line.text = super::super::translation::decode(bytes);
            line.layout = None;
        }
    });
    0
}

pub(super) fn clear() {
    NEXT.with_borrow_mut(|next| next.used = 0);
    publish();
}

pub fn publish() {
    NEXT.with_borrow_mut(|next| {
        let mut current = DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(next, &mut *current);
        current.fresh = true;
        next.used = 0;
    });
}

impl Frame {
    pub fn paint(&mut self, painter: &egui::Painter, rect: egui::Rect, height: u32) {
        // Swap reusable buffers so neither font layout nor painting holds the game lock.
        {
            let mut current = DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
            if current.fresh {
                std::mem::swap(self, &mut *current);
                self.fresh = false;
            }
        }
        if self.used == 0 || !rect.is_positive() || self.width <= 0. || self.height <= 0. {
            return;
        }
        let sx = rect.width() / self.width;
        let sy = rect.height() / self.height;
        let left = rect.center().x - 300. * sx;
        let right = rect.center().x + 300. * sx;
        let size = (height as f32 * 1.09).min(18.) * sy;
        let lines = &mut self.lines[..self.used];
        for line in lines.iter() {
            let y = rect.top() + line.y * sy;
            let band = egui::Rect::from_min_max(
                egui::pos2(left, y - 9. * sy),
                egui::pos2(right, y + 9. * sy),
            );
            painter.rect_filled(band, 0., Color32::from_black_alpha(152));
            if line.selected {
                painter.rect_filled(
                    egui::Rect::from_min_size(band.min, egui::vec2(3. * sx, band.height())),
                    0.,
                    Color32::from_rgb(255, 214, 89),
                );
            }
        }
        let generation = GENERATION.load(Ordering::Relaxed);
        for line in lines {
            let x = rect.left() + line.x * sx;
            let y = rect.top() + line.y * sy;
            let color = if line.selected {
                Color32::from_rgb(255, 214, 89)
            } else {
                Color32::WHITE
            };
            let limit = (right - x - 4. * sx).max(1.);
            let key = [size, limit, painter.ctx().pixels_per_point()];
            let galley = if let Some((k, revision, g)) = &line.layout
                && *k == key
                && *revision == generation
            {
                Arc::clone(g)
            } else {
                let layout = |size| {
                    painter.layout_no_wrap(
                        line.text.clone(),
                        egui::FontId::new(size, egui::FontFamily::Name("subtitle".into())),
                        Color32::WHITE,
                    )
                };
                let mut g = layout(size);
                if g.size().x > limit {
                    g = layout(size * limit / g.size().x);
                }
                line.layout = Some((key, generation, Arc::clone(&g)));
                g
            };
            painter.galley_with_override_text_color(
                egui::pos2(x, y - galley.size().y * 0.5),
                galley,
                color,
            );
        }
    }
}
