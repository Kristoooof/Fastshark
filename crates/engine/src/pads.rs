//! Game controllers, as the system tells about them.

/// What is pressed on one, in the order and with the signs of XInput.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub index: u8,
    pub buttons: u16,
    pub triggers: [u8; 2],
    /// Left stick, right stick; up is positive.
    pub axes: [i16; 4],
}

/// There are never more.
pub const MOST: usize = 4;

/// The buttons in the order of the standard, which has the triggers at 6 and 7.
const ORDER: [u16; 17] = [
    0x1000, 0x2000, 0x4000, 0x8000, 0x0100, 0x0200, 0, 0, 0x0020, 0x0010, 0x0040, 0x0080, 0x0001, 0x0002, 0x0004,
    0x0008, 0x0400,
];

impl Pad {
    /// How far each button is pressed, from 0 to 1.
    pub fn pressed(&self) -> [f64; 17] {
        std::array::from_fn(|i| match i {
            6 | 7 => f64::from(self.triggers[i - 6]) / 255.0,
            _ => f64::from(u8::from(self.buttons & ORDER[i] != 0)),
        })
    }

    /// The sticks from -1 to 1, where down is positive.
    pub fn sticks(&self) -> [f64; 4] {
        std::array::from_fn(|i| {
            let v = (f64::from(self.axes[i]) / 32767.0).max(-1.0);
            // Without a negative zero.
            if i % 2 == 1 { 0.0 - v } else { v }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order() {
        let p = Pad { index: 0, buttons: 0x1000 | 0x0008, triggers: [0, 255], axes: [32767, -32768, 0, 0] };
        let on: Vec<usize> = (0..17).filter(|i| p.pressed()[*i] == 1.0).collect();
        assert_eq!((on, p.sticks()), (vec![0, 7, 15], [1.0, 1.0, 0.0, 0.0]));
    }
}
