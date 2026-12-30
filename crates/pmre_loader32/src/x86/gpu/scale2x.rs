//! Edge-aware 2x enlargement of small RGBA textures at upload time.
//! Keep alpha and exact palette values, including colour-key transparency.
#![allow(clippy::arithmetic_side_effects)] // width and height limited to 512 by the caller

type Pixel = [u8; 4];

fn similar(a: Pixel, b: Pixel) -> bool {
    a[3] == b[3]
        && a[0].abs_diff(b[0]) <= 12
        && a[1].abs_diff(b[1]) <= 12
        && a[2].abs_diff(b[2]) <= 12
}

pub(super) fn corners(p: Pixel, up: Pixel, down: Pixel, left: Pixel, right: Pixel) -> [Pixel; 4] {
    // Only extend a corner if opposite neighbours disagree on both axes.
    if similar(up, down) || similar(left, right) {
        return [p; 4];
    }
    let corner = |a, b| if similar(a, b) { a } else { p };
    [
        corner(left, up),
        corner(right, up),
        corner(left, down),
        corner(right, down),
    ]
}

pub(super) fn enlarge(bytes: &[u8], w: usize, h: usize, out: &mut Vec<u8>) {
    let (src, _) = bytes.as_chunks::<4>();
    out.resize(w * h * 16, 0);
    let (dst, _) = out.as_chunks_mut::<4>();
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let p = src[row + x];
            let up = src[y.saturating_sub(1) * w + x];
            let down = src[(y + 1).min(h - 1) * w + x];
            let left = src[row + x.saturating_sub(1)];
            let right = src[row + (x + 1).min(w - 1)];
            let [a, b, c, d] = corners(p, up, down, left, right);
            let i = row * 4 + x * 2;
            dst[i] = a;
            dst[i + 1] = b;
            dst[i + 2 * w] = c;
            dst[i + 2 * w + 1] = d;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_and_transparent_edges_keep_palette() {
        let t = [0; 4];
        let p = [90, 130, 255, 255];
        let src = [p, p, t, p, t, t, t, t, t];
        let mut out = Vec::new();
        enlarge(src.as_flattened(), 3, 3, &mut out);
        let (dst, _) = out.as_chunks::<4>();
        assert_eq!(dst.len(), 36);
        assert_eq!(dst[14], p);
        assert_eq!(dst[15], t);
        assert_eq!(dst[20], t);
        assert_eq!(dst[21], t);
        assert!(dst.iter().all(|v| *v == p || *v == t));
        enlarge(&p, 1, 1, &mut out);
        assert_eq!(out, [p; 4].as_flattened());
    }
}
