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
        plan.resample(&source, &mut dst)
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
