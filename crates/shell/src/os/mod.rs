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
