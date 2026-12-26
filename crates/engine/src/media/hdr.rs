//! Films that are brighter and more colourful than a page can be, made to fit:
//! white is where it is on the page, and what is brighter is pressed together.
//! The numbers are those of Chromium.

use std::sync::OnceLock;

/// Brightness of white on a page and of the brightest spot of a film.
const WHITE: f32 = 203.0;
const PEAK: f32 = 1000.0 / WHITE;
/// Steps of the table from light to numbers.
const STEPS: usize = 4096;

pub struct Map {
    /// Light for each number, 1 is white.
    light: [f32; 256],
    /// Also for the eye: `light` times this power of the brightness.
    is_hlg: bool,
}

fn pq(v: f32) -> f32 {
    let p = v.powf(1.0 / 78.843_75);
    ((p - 0.835_937_5).max(0.0) / (18.851_562 - 18.6875 * p)).powf(1.0 / 0.159_301_76) * 10_000.0 / WHITE
}

fn hlg(v: f32) -> f32 {
    if v <= 0.5 { v * v / 3.0 } else { (((v - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12.0 }
}

/// What to multiply colours with of which the largest number is `most`. White
/// is half as bright as the page; above it an arc leads up to the peak.
#[inline(always)]
fn pressed(most: f32) -> f32 {
    if most <= 1.0 {
        return 0.5;
    }
    if most >= PEAK {
        return 1.0 / most;
    }
    // From (1, 0.5) by (1.65, 0.825) to (PEAK, 1).
    const A: f32 = 1.0 - 2.0 * 1.65 + PEAK;
    let t = ((1.69 + 4.0 * A * (most - 1.0)).sqrt() - 1.3) / (2.0 * A);
    (0.5 + t * (0.65 - 0.15 * t)) / most
}

fn numbers() -> &'static [u8; STEPS + 1] {
    static TABLE: OnceLock<Box<[u8; STEPS + 1]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let one = |i: usize| {
            let v = i as f32 / STEPS as f32;
            let v = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            (v * 255.0).round() as u8
        };
        Box::new(std::array::from_fn(one))
    })
}

impl Map {
    /// For the `transfer_characteristics` of a film, if it needs one.
    pub fn of(transfer: Option<u8>) -> Option<&'static Map> {
        static MAPS: [OnceLock<Box<Map>>; 2] = [const { OnceLock::new() }; 2];
        let is_hlg = match transfer {
            Some(16) => false,
            Some(18) => true,
            _ => return None,
        };
        let new = || {
            let light = std::array::from_fn(|i| {
                let v = i as f32 / 255.0;
                if is_hlg { hlg(v) } else { pq(v) }
            });
            Box::new(Map { light, is_hlg })
        };
        Some(MAPS[usize::from(is_hlg)].get_or_init(new))
    }

    /// Turns a row of `0xRRGGBB` into the colours of a page.
    pub fn apply(&self, row: &mut [u32]) {
        let numbers = numbers();
        let (mut last, mut same) = (u32::MAX, 0);
        for p in row {
            // Neighbours are often the same.
            let v = *p & 0xFF_FFFF;
            if v != last {
                (last, same) = (v, self.one(v, numbers));
            }
            *p = *p & 0xFF00_0000 | same;
        }
    }

    #[inline(always)]
    fn one(&self, v: u32, numbers: &[u8; STEPS + 1]) -> u32 {
        let [b, g, r, _] = v.to_le_bytes().map(|v| self.light[usize::from(v)]);
        let most = r.max(g).max(b);
        // How much brighter it is on a screen as bright as the film wants.
        let eye = if self.is_hlg { (0.2627 * r + 0.678 * g + 0.0593 * b).max(1e-6).powf(0.2) * PEAK } else { 1.0 };
        let less = eye * pressed(most * eye);
        let (r, g, b) = (r * less, g * less, b * less);
        let fit = |v: f32| u32::from(numbers[(v.clamp(0.0, 1.0) * STEPS as f32 + 0.5) as usize]);
        // From the wide colours of BT.2020 to those of the page.
        fit(1.660_491 * r - 0.587_641 * g - 0.072_85 * b) << 16
            | fit(-0.124_55 * r + 1.132_9 * g - 0.008_349 * b) << 8
            | fit(-0.018_151 * r - 0.100_579 * g + 1.118_73 * b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_in_chromium() {
        // The film's own colours, and what Chromium shows for them.
        let near = |transfer: u8, from: u32, want: u32| {
            let mut row = [from | 0xFF00_0000];
            Map::of(Some(transfer)).expect("map").apply(&mut row);
            let far =
                row[0].to_le_bytes().into_iter().zip((want | 0xFF00_0000).to_le_bytes()).map(|(a, b)| a.abs_diff(b));
            assert!(far.max() <= Some(3), "{transfer} {from:06x}: {:06x}, not {want:06x}", row[0]);
        };
        for (grey, pq, hlg) in [(0, 0, 0), (38, 8, 20), (76, 43, 53), (115, 104, 88), (148, 187, 120), (191, 254, 187)]
        {
            near(16, grey * 0x01_0101, pq * 0x01_0101);
            near(18, grey * 0x01_0101, hlg * 0x01_0101);
        }
        near(16, 0x73_0000, 0x84_0000);
        near(16, 0x00_7300, 0x00_6E00);
        near(16, 0xFF_0000, 0xFF_0000);
        near(18, 0x73_0073, 0x63_0053);
        near(18, 0x94_593B, 0x86_3B26);
        assert!(Map::of(Some(1)).is_none() && Map::of(None).is_none());
    }
}
