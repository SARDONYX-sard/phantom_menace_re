//! Perspective zoom and lock-on projection on the game thread.
use super::{controller, get, va};
use eframe::egui::{self, Color32};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const MIN_ZOOM: u32 = 60;
pub const MAX_ZOOM: u32 = 160;
static ZOOM: AtomicU32 = AtomicU32::new(100);
static MARKER: AtomicU32 = AtomicU32::new(0);
thread_local! {
    static ORIGINAL: Cell<Option<(u32, u32)>> = const {Cell::new(None)};
}

pub fn set_zoom(percent: u32) {
    ZOOM.store(percent.clamp(MIN_ZOOM, MAX_ZOOM), Relaxed);
}

fn zoomed_fov(degrees: f32, percent: u32) -> f32 {
    let half = (degrees * 0.5).to_radians();
    (2. * (half.tan() * 100. / percent as f32).atan().to_degrees()).clamp(5., 150.)
}

pub(super) fn begin() {
    let zoom = ZOOM.load(Relaxed);
    let camera = get(0x6faaa4);
    if zoom == 100 || camera == 0 || get(super::MENU) != 0 || get(super::STATE) != 2 {
        return;
    }
    // SAFETY: the current camera is live during the frame. Only perspective
    // cameras (mode 1) have a horizontal FOV at +38h.
    let current = unsafe {
        let p = camera as *const u32;
        if p.read_unaligned() != 1 || p.add(1).read_unaligned() == 0 {
            return;
        }
        p.add(14).read_unaligned()
    };
    let degrees = f32::from_bits(current);
    if (5.0..=179.).contains(&degrees) {
        ORIGINAL.set(Some((camera, current)));
        invoke!(0x475cdb, camera, zoomed_fov(degrees, zoom).to_bits());
        // Models cache the lens during BeginFrame, before world traversal.
        // Refresh their projection too so actors stay aligned with shadows.
        invoke!(0x40ef40);
    }
}

pub(super) fn finish() {
    if let Some((camera, original)) = ORIGINAL.take()
        && get(0x6faaa4) == camera
    {
        // Restore the authored lens before the next script update.
        invoke!(0x475cdb, camera, original);
        invoke!(0x40ef40);
    }
}

pub fn sky_scale() -> f32 {
    // The outdoor clear can run before the world projection is installed.
    100. / ZOOM.load(Relaxed) as f32
}

fn pack([x, y, _]: [f32; 3], width: u32, height: u32) -> u32 {
    let (u, v) = (x / width as f32, y / height as f32);
    if !(0.0..=1.).contains(&u) || !(0.0..=1.).contains(&v) {
        return 0;
    }
    ((u * 65534.) as u32) << 16 | ((v * 65534.) as u32).wrapping_add(1)
}

pub(super) fn project_target() {
    let camera = get(0x6faaa4);
    let Some(mut point) = controller::lock_point().filter(|_| camera != 0 && get(0x6cf6a0) == 0)
    else {
        MARKER.store(0, Relaxed);
        return;
    };
    // Use the same world-to-view matrix and perspective divide as the
    // renderer. Only the normalized screen coordinates cross threads.
    invoke!(0x47e85a, point.as_mut_ptr() as u32, camera.wrapping_add(8));
    let mut screen = [0f32; 3];
    let marker = if point[1] > 0.01 {
        invoke!(0x4763ec, screen.as_mut_ptr() as u32, point.as_ptr() as u32);
        pack(screen, get(0x6d89d4), get(0x6d89ec))
    } else {
        0
    };
    MARKER.store(marker, Relaxed);
}

pub fn paint(painter: &egui::Painter, rect: egui::Rect) {
    let marker = MARKER.load(Relaxed);
    if marker == 0 || !controller::LOCKED.load(Relaxed) {
        return;
    }
    let center = rect.lerp_inside(egui::vec2(
        (marker >> 16) as f32 / 65534.,
        (marker & 65535).wrapping_sub(1) as f32 / 65534.,
    ));
    let radius = (rect.height() * 0.024).clamp(10., 26.);
    for (width, color) in [
        (4., Color32::from_black_alpha(210)),
        (2., Color32::from_rgb(255, 192, 48)),
    ] {
        let stroke = egui::Stroke::new(width, color);
        painter.circle_stroke(center, radius, stroke);
        let arm = radius * 0.55;
        painter.hline(center.x - arm..=center.x + arm, center.y, stroke);
        painter.vline(center.x, center.y - arm..=center.y + arm, stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_scales_focal_length() {
        assert!((zoomed_fov(90., 100) - 90.).abs() < 0.001);
        assert!(zoomed_fov(90., 60) > 90.);
        assert!(zoomed_fov(90., 160) < 90.);
    }
    #[test]
    fn marker_rejects_offscreen_and_tracks_resolution() {
        assert_ne!(pack([0.; 3], 640, 480), 0);
        assert_eq!(pack([641., 20., 1.], 640, 480), 0);
        assert_eq!(
            pack([320., 240., 1.], 640, 480),
            pack([640., 480., 1.], 1280, 960)
        );
    }
}
