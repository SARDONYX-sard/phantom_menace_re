//! Resample a changed texture once. Reuse filter weights for matching dimensions.
use pic_scale::{
    ImageSize, ImageStore, ImageStoreMut, PicScaleError, Resampling, ResamplingFunction, Scaler,
};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Plans {
    cache: HashMap<(usize, usize, usize, bool), Arc<Resampling<u8, 4>>>,
}

impl Plans {
    // Inputs are capped at 512 × 512 with an output factor of at most 12.
    #[allow(clippy::arithmetic_side_effects)]
    pub fn resize(
        &mut self,
        src: &[u8],
        size: (u32, u32),
        factor: u32,
        alpha: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), PicScaleError> {
        let (w, h, k) = (size.0 as usize, size.1 as usize, factor as usize);
        let key = (w, h, k, alpha);
        let source = ImageStore::<u8, 4>::from_slice(src, w, h)?;
        let (tw, th) = (w * k, h * k);
        if self.cache.len() >= 64 && !self.cache.contains_key(&key) {
            self.cache.clear();
        }
        let plan = match self.cache.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(
                Scaler::new(ResamplingFunction::Lanczos3).plan_rgba_resampling(
                    ImageSize::new(w, h),
                    ImageSize::new(tw, th),
                    alpha,
                )?,
            ),
        };
        out.resize(tw * th * 4, 0);
        let mut dst = ImageStoreMut::<u8, 4>::from_slice(out, tw, th)?;
        plan.resample(&source, &mut dst)?;
        protect_edges(src, w, h, k, out);
        Ok(())
    }
}

// Negative Lanczos lobes can leave light and dark outlines even two texels
// away from an edge. Bound smooth regions by the nearby source colours.
// Across sharp transitions, keep palette colours and alpha together.
#[allow(clippy::arithmetic_side_effects)] // same dimensions as resize()
fn protect_edges(src: &[u8], w: usize, h: usize, k: usize, out: &mut [u8]) {
    let src = src.as_chunks::<4>().0;
    let dst = out.as_chunks_mut::<4>().0;
    let stride = w * k;
    for y in 0..h {
        let row = y * w;
        let top = y.saturating_sub(1) * w;
        let bottom = (y + 1).min(h - 1) * w;
        for x in 0..w {
            let l = x.saturating_sub(1);
            let r = (x + 1).min(w - 1);
            let p = src[row + x];
            let mut lo = p;
            let mut hi = p;
            for base in [top, row, bottom] {
                for q in &src[base + l..=base + r] {
                    for c in 0..4 {
                        lo[c] = lo[c].min(q[c]);
                        hi[c] = hi[c].max(q[c]);
                    }
                }
            }
            let sharp = hi[3] != lo[3] || (0..3).any(|c| hi[c] - lo[c] >= 64);
            let start = y * k * stride + x * k;
            if sharp || lo == hi {
                let corners = super::scale2x::corners(
                    p,
                    src[top + x],
                    src[bottom + x],
                    src[row + l],
                    src[row + r],
                );
                for j in 0..k {
                    let i = start + j * stride;
                    let line = &mut dst[i..i + k];
                    let side = if j < k / 2 { 0 } else { 2 };
                    let n = k / 2 - j.min(k - 1 - j);
                    line[..n].fill(corners[side]);
                    line[n..k - n].fill(p);
                    line[k - n..].fill(corners[side + 1]);
                }
            } else {
                for j in 0..k {
                    let i = start + j * stride;
                    for q in &mut dst[i..i + k] {
                        for c in 0..4 {
                            q[c] = q[c].clamp(lo[c], hi[c]);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharp_boundaries_do_not_bleed_or_ring() {
        let mut plans = Plans::default();
        let mut out = Vec::new();
        let dark = [48, 64, 72, 255];
        for light in [[200, 185, 170, 255], [0; 4]] {
            let row = [dark, dark, dark, light, light, light];
            let src = [row; 4];
            for k in 2..=12 {
                plans
                    .resize(
                        src.as_flattened().as_flattened(),
                        (6, 4),
                        k,
                        false,
                        &mut out,
                    )
                    .unwrap();
                for (chunk, expected) in out
                    .as_chunks::<4>()
                    .0
                    .chunks_exact(k as usize)
                    .zip(row.iter().cycle())
                {
                    assert!(chunk.iter().all(|p| p == expected));
                }
            }
        }
    }

    #[test]
    fn reuses_plan_and_output_and_handles_transparency() {
        let mut plans = Plans::default();
        let mut out = Vec::new();
        let src = [255; 64];
        for k in (2..=12).chain([12]) {
            plans.resize(&src, (4, 4), k, false, &mut out).unwrap();
            assert_eq!(
                out.len(),
                64usize
                    .saturating_mul(k as usize)
                    .saturating_mul(k as usize)
            );
            assert!(out.iter().all(|&v| v >= 254));
        }
        assert_eq!(plans.cache.len(), 11);
        let ptr = out.as_ptr();
        plans.resize(&[0; 64], (4, 4), 12, true, &mut out).unwrap();
        assert_eq!(ptr, out.as_ptr());
        assert!(out.as_chunks::<4>().0.iter().all(|p| p[3] == 0));
    }
}
