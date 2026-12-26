//! Sound as a sum of waves, and back.

use std::f64::consts::PI;

pub struct Fft {
    size: usize,
    /// Cosines and sines of one turn.
    turn: Vec<(f32, f32)>,
}

impl Fft {
    /// `size` has to be a power of two.
    pub fn new(size: usize) -> Fft {
        let part = |i: usize| (2.0 * PI * i as f64 / size as f64).sin_cos();
        Fft { size, turn: (0..size / 2).map(part).map(|(s, c)| (c as f32, s as f32)).collect() }
    }

    /// Turns numbers with a real and an imaginary part around in place. The
    /// way back leaves everything `size` times too large.
    pub fn run(&self, re: &mut [f32], im: &mut [f32], back: bool) {
        let n = self.size;
        let shift = usize::BITS - n.trailing_zeros();
        for i in 1..n {
            let j = i.reverse_bits() >> shift;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if back { 1.0 } else { -1.0 };
        let mut half = 1;
        while half < n {
            let step = n / 2 / half;
            for start in (0..n).step_by(2 * half) {
                let (ra, rb) = re[start..start + 2 * half].split_at_mut(half);
                let (ia, ib) = im[start..start + 2 * half].split_at_mut(half);
                for k in 0..half {
                    let (c, s) = self.turn[k * step];
                    let s = s * sign;
                    let (r, i) = (rb[k] * c - ib[k] * s, rb[k] * s + ib[k] * c);
                    (rb[k], ib[k]) = (ra[k] - r, ia[k] - i);
                    ra[k] += r;
                    ia[k] += i;
                }
            }
            half *= 2;
        }
    }
}
