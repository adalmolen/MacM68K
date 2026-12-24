//! Scales the picture to the window. Pixels stay sharp: only the output
//! pixels that lie on the edge between two source pixels are blended.

/// Largest rectangle of the shape `w` x `h` inside `ow` x `oh`: x, y, width
/// and height.
pub fn fit(w: usize, h: usize, ow: usize, oh: usize) -> (usize, usize, usize, usize) {
    let (fw, fh) = if ow * h <= oh * w { (ow, ow * h / w) } else { (oh * w / h, oh) };
    let (fw, fh) = (fw.max(1), fh.max(1));
    ((ow - fw.min(ow)) / 2, (oh - fh.min(oh)) / 2, fw, fh)
}

/// For every output position: the source pixel and the share (0 - 256) of
/// the pixel after it.
fn axis(src: usize, dst: usize) -> Vec<(usize, u32)> {
    let scale = dst as f64 / src as f64;
    (0..dst)
        .map(|o| {
            let p = ((o as f64 + 0.5) / scale - 0.5).max(0.0);
            let i = p as usize;
            if i + 1 >= src {
                return (src - 1, 0);
            }
            let t = ((p.fract() - 0.5) * scale.max(1.0) + 0.5).clamp(0.0, 1.0);
            (i, (t * 256.0) as u32)
        })
        .collect()
}

#[inline]
fn mix(a: u32, b: u32, t: u32) -> u32 {
    if t == 0 || a == b {
        return a;
    }
    let part = |m: u32| ((a & m) as u64 * (256 - t) as u64 + (b & m) as u64 * t as u64 >> 8) as u32 & m;
    part(0xFF_00FF) | part(0xFF00)
}

#[derive(Default)]
pub struct Scaler {
    size: (usize, usize, usize, usize),
    x: Vec<(usize, u32)>,
    y: Vec<(usize, u32)>,
    /// The two most recent source lines, widened.
    lines: [(usize, Vec<u32>); 2],
}

impl Scaler {
    /// Draw `src` (`w` pixels wide) into the middle of `out` (`ow` x `oh`).
    pub fn draw(&mut self, src: &[u32], w: usize, out: &mut Vec<u32>, ow: usize, oh: usize) {
        let h = src.len() / w;
        let (x0, y0, fw, fh) = fit(w, h, ow, oh);
        if self.size != (w, h, fw, fh) {
            self.size = (w, h, fw, fh);
            self.x = axis(w, fw);
            self.y = axis(h, fh);
        }
        if out.len() != ow * oh {
            out.clear();
            out.resize(ow * oh, 0);
        }
        self.lines.iter_mut().for_each(|l| l.0 = usize::MAX);
        for (r, &(i, t)) in self.y.iter().enumerate() {
            for n in [i, (i + 1).min(h - 1)] {
                let slot = &mut self.lines[n & 1];
                if slot.0 != n {
                    slot.0 = n;
                    slot.1.clear();
                    let line = &src[n * w..][..w];
                    slot.1.extend(self.x.iter().map(|&(i, t)| if t == 0 { line[i] } else { mix(line[i], line[i + 1], t) }));
                }
            }
            let dst = &mut out[(y0 + r) * ow + x0..][..fw];
            let a = &self.lines[i & 1].1;
            if t == 0 {
                dst.copy_from_slice(a);
            } else {
                let b = &self.lines[(i & 1) ^ 1].1;
                dst.iter_mut().zip(a.iter().zip(b)).for_each(|(d, (a, b))| *d = mix(*a, *b, t));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_factors_stay_sharp() {
        let src = [1, 2, 3, 4, 5, 6];
        let mut out = vec![];
        Scaler::default().draw(&src, 3, &mut out, 6, 4);
        assert_eq!(out, [1, 1, 2, 2, 3, 3, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 4, 4, 5, 5, 6, 6]);
    }

    #[test]
    fn keeps_the_shape() {
        assert_eq!(fit(640, 480, 1280, 1000), (0, 20, 1280, 960));
        assert_eq!(fit(640, 480, 1000, 480), (180, 0, 640, 480));
        for (w, h) in [(333, 200), (1000, 999), (100, 3000), (1, 1)] {
            let mut out = vec![];
            Scaler::default().draw(&vec![7; 640 * 480], 640, &mut out, w, h);
            assert_eq!(out.len(), w * h);
            assert_eq!(out[w * (h / 2) + w / 2], 7);
        }
    }
}
