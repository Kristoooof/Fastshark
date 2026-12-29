//! Waiting for messages, but not longer than wanted. Windows counts time in
//! steps of 16 ms unless a program asks for better: then an animation gets
//! only half of its pictures. Asking costs power, so it is only done while
//! somebody really waits for such short times.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Makes the clock of the system exact, or lets it go again. Set once at the
/// start where that makes a difference.
pub static EXACT: OnceLock<fn(bool)> = OnceLock::new();

/// Below this the steps of the clock matter.
const SHORT: Duration = Duration::from_millis(40);
/// So long after the last short wait the clock may be coarse again.
const REST: Duration = Duration::from_secs(1);

/// When somebody waited for a short time, as long as the clock is exact.
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// Asks for an exact clock before a short wait. Before a long one, says after
/// what time to look again whether it is still needed.
fn prepare(wait: Option<Duration>) -> Option<Duration> {
    let set = EXACT.get()?;
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if wait.is_some_and(|w| w < SHORT) {
        if last.replace(Instant::now()).is_none() {
            set(true);
        }
        return None;
    }
    let left = REST.saturating_sub((*last)?.elapsed());
    if left.is_zero() {
        *last = None;
        set(false);
        return None;
    }
    Some(left)
}

/// The next message, or nothing if there is none in time. Without a limit it
/// waits as long as it takes.
pub fn receive<T>(from: &Receiver<T>, wait: Option<Duration>) -> Result<T, RecvTimeoutError> {
    let until = wait.map(|w| Instant::now() + w);
    loop {
        let left = until.map(|u| u.saturating_duration_since(Instant::now()));
        match (left, prepare(left)) {
            (None, None) => return from.recv().map_err(|_| RecvTimeoutError::Disconnected),
            (Some(l), None) => return from.recv_timeout(l),
            (l, Some(look)) => match from.recv_timeout(l.map_or(look, |l| l.min(look))) {
                Err(RecvTimeoutError::Timeout) if l.is_none_or(|l| l > look) => {}
                r => return r,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::mpsc::channel;

    static ASKED: AtomicI32 = AtomicI32::new(0);

    #[test]
    fn exact_only_while_needed() {
        let _ = EXACT.set(|on| {
            ASKED.fetch_add(if on { 1 } else { -1 }, Ordering::SeqCst);
        });
        let (tx, rx) = channel::<u8>();
        let ms = Duration::from_millis;
        assert_eq!(receive(&rx, Some(ms(5))), Err(RecvTimeoutError::Timeout));
        assert_eq!(receive(&rx, Some(ms(5))), Err(RecvTimeoutError::Timeout));
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        let start = Instant::now();
        assert_eq!(receive(&rx, Some(ms(1300))), Err(RecvTimeoutError::Timeout));
        assert!(start.elapsed() >= ms(1300));
        // Other tests may wait as well, but nobody asks twice.
        assert!((0..=1).contains(&ASKED.load(Ordering::SeqCst)));
        tx.send(7).expect("open");
        assert_eq!(receive(&rx, None), Ok(7));
        drop(tx);
        assert_eq!(receive(&rx, None), Err(RecvTimeoutError::Disconnected));
    }
}
