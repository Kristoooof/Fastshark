//! What differs between operating systems: starting a process that may do
//! almost nothing, and memory that two processes see.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

use std::io::{Read, Write};

pub type Reader = Box<dyn Read + Send>;
pub type Writer = Box<dyn Write + Send>;

/// Whether processes of sites are kept from files, network and so on.
pub const CONFINES: bool = cfg!(windows);

/// First argument of a program that is started for a site.
pub const SITE_PROCESS: &str = "--site-process";

#[cfg(test)]
mod tests {
    use super::memory_of;

    /// What is set aside but was never touched is not in use.
    #[test]
    fn only_used_memory_counts() {
        const SIZE: usize = 256 << 20;
        let now = || memory_of(std::process::id()).expect("measured");
        let before = now();
        let mut large = vec![0u8; SIZE];
        assert!(now() < before + SIZE / 2);
        large.iter_mut().step_by(4096).for_each(|b| *b = 1);
        assert!(now() > before + SIZE * 3 / 4);
        assert_eq!(std::hint::black_box(&large)[4096], 1);
    }
}
