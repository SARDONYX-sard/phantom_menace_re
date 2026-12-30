use super::super::{gpu, present};
use eframe::egui::ColorImage;
use image::codecs::jpeg::JpegEncoder;
use std::io::{self, Cursor};

const WIDTH: usize = 960;
const HEIGHT: usize = 720;

#[derive(Default)]
pub(super) struct Encoder {
    rgb: Vec<u8>,
}

impl Encoder {
    pub(super) fn capture(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        if let Some(gpu) = present::latest_gpu_frame() {
            return gpu::display_pixels(&gpu, |pixels, pitch| {
                self.encode(pixels, gpu.width, gpu.height, pitch, gpu.render_scale, out)
            })
            .unwrap_or(Ok(()));
        } else if let Some(frame) = present::latest_frame() {
            return self.encode(
                &frame.rgba,
                frame.width,
                frame.height,
                frame.width.saturating_mul(4),
                1,
                out,
            );
        }
        Ok(())
    }

    // Bound the source dimensions before computing sample offsets on i686.
    #[allow(clippy::arithmetic_side_effects)]
    fn encode(
        &mut self,
        pixels: &[u8],
        width: usize,
        height: usize,
        pitch: usize,
        render_scale: usize,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        if width == 0
            || height == 0
            || width > 32768
            || height > 32768
            || pitch < width.saturating_mul(4)
            || pixels.len() < pitch.saturating_mul(height)
        {
            return Err(io::Error::other("Invalid game frame"));
        }
        // Sample the internal texture directly into the JPEG input. The guest
        // scales the game's native resolution to its own window.
        let scale = (WIDTH as f64 / width as f64)
            .min(HEIGHT as f64 / height as f64)
            .min(1.0 / render_scale.max(1) as f64);
        let w = ((width as f64 * scale).round() as usize).max(1);
        let h = ((height as f64 * scale).round() as usize).max(1);
        let rgb = &mut self.rgb;
        rgb.clear();
        rgb.reserve(w * h * 3);
        for y in 0..h {
            let row = ((2 * y + 1) * height / (2 * h)) * pitch;
            for x in 0..w {
                let i = row + ((2 * x + 1) * width / (2 * w)) * 4;
                rgb.extend_from_slice(&pixels[i..i + 3]);
            }
        }
        JpegEncoder::new_with_quality(out, 78)
            .encode(rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8)
            .map_err(io::Error::other)?;
        Ok(())
    }
}

pub(super) fn decode(jpeg: &[u8]) -> io::Result<ColorImage> {
    let mut reader = image::ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(WIDTH as u32);
    limits.max_image_height = Some(HEIGHT as u32);
    limits.max_alloc = Some(16 << 20);
    reader.limits(limits);
    let rgb = reader.decode().map_err(io::Error::other)?.into_rgb8();
    Ok(ColorImage::from_rgb(
        [rgb.width() as usize, rgb.height() as usize],
        &rgb,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(
        pixels: &[u8],
        width: usize,
        height: usize,
        pitch: usize,
        scale: usize,
    ) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Encoder::default().encode(pixels, width, height, pitch, scale, &mut out)?;
        Ok(out)
    }

    #[test]
    fn padded_rows_and_scaling() {
        let mut pixels = vec![0; 4096 * 768];
        for row in pixels.as_chunks_mut::<4096>().0 {
            for px in row[..4000].as_chunks_mut::<4>().0 {
                px[0] = 255;
            }
        }
        let image = decode(&encode(&pixels, 1000, 768, 4096, 1).unwrap()).unwrap();
        assert_eq!(image.resolution(), [938, 720]);
        assert!(image.pixels().iter().all(|p| p.r() > 240 && p.b() < 10));
        assert!(decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn internal_render_scale_does_not_enlarge_stream() {
        for scale in [1, 2, 3] {
            let (width, height) = (640 * scale, 480 * scale);
            let pitch = width * 4;
            let pixels = vec![128; pitch * height];
            let jpeg = encode(&pixels, width, height, pitch, scale).unwrap();
            assert_eq!(decode(&jpeg).unwrap().resolution(), [640, 480]);
        }
    }
}
