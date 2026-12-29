//! Asks the system about game controllers for the sites that want to know, as
//! long as somebody looks at them.

use crate::os;
use crate::proto::ToSite;
use crate::sites::Site;
use fastshark_engine::pads::{MOST, Pad};
use std::sync::Weak;
use std::time::{Duration, Instant};

/// Begins with it. Ends with the site.
pub fn watch(site: Weak<Site>) {
    let t = std::thread::Builder::new().name("pads".into()).stack_size(256 << 10);
    let _ = t.spawn(move || {
        let mut last: Vec<Pad> = Vec::new();
        // Asking for one that is not there takes long.
        let mut absent = [Instant::now(); MOST];
        loop {
            let Some(s) = site.upgrade() else { return };
            if !s.is_seen() {
                drop(s);
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            let mut now = Vec::new();
            for (i, next) in absent.iter_mut().enumerate() {
                if *next > Instant::now() {
                    continue;
                }
                match os::pad(i as u8) {
                    Some(p) => now.push(p),
                    None => *next = Instant::now() + Duration::from_secs(2),
                }
            }
            if now != last {
                s.send(ToSite::Pads(now.clone()));
                last = now;
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(if last.is_empty() { 500 } else { 8 }));
        }
    });
}
