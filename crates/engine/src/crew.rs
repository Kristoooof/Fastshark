//! Threads that wait a moment for more work of the same kind. Starting one
//! costs more than a small picture takes to draw.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Without work they go, and give their memory back.
const PATIENCE: Duration = Duration::from_secs(4);

type Work = dyn Fn(usize) + Sync;

struct Job {
    work: *const Work,
    count: usize,
    next: AtomicUsize,
    failed: AtomicBool,
    /// Parts that are not finished.
    left: Mutex<usize>,
    done: Condvar,
}

// SAFETY: `work` can be used by all threads, and only is while `each` waits.
unsafe impl Send for Job {}
// SAFETY: as above; the rest is made for sharing.
unsafe impl Sync for Job {}

impl Job {
    /// Does parts until none is left to begin with.
    fn help(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= self.count {
                return;
            }
            // SAFETY: part `i` is not finished, so `each` still waits and keeps
            // what `work` points to.
            let work = unsafe { &*self.work };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(i))).is_err() {
                self.failed.store(true, Ordering::Relaxed);
            }
            let mut left = lock(&self.left);
            *left -= 1;
            if *left == 0 {
                self.done.notify_all();
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct State {
    jobs: VecDeque<Arc<Job>>,
    waiting: usize,
}

pub struct Crew {
    name: &'static str,
    state: Mutex<State>,
    news: Condvar,
}

impl Crew {
    pub const fn new(name: &'static str) -> Crew {
        let state = Mutex::new(State { jobs: VecDeque::new(), waiting: 0 });
        Crew { name, state, news: Condvar::new() }
    }

    /// Runs `work` for each number below `count`, also on this thread, and
    /// returns when all is done. Panics if one of them did.
    pub fn each(&'static self, count: usize, work: &(dyn Fn(usize) + Sync)) {
        if count <= 1 {
            return (0..count).for_each(work);
        }
        // SAFETY: only the lifetime changes. All uses end before `left` is 0,
        // and nothing leaves this function before that.
        let work =
            unsafe { std::mem::transmute::<*const (dyn Fn(usize) + Sync), *const Work>(std::ptr::from_ref(work)) };
        let job = Arc::new(Job {
            work,
            count,
            next: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            left: Mutex::new(count),
            done: Condvar::new(),
        });
        let mut state = lock(&self.state);
        (1..count).for_each(|_| state.jobs.push_back(job.clone()));
        let missing = state.jobs.len().saturating_sub(state.waiting);
        drop(state);
        self.news.notify_all();
        for _ in 0..missing.min(count - 1) {
            let b = std::thread::Builder::new().name(self.name.into()).stack_size(crate::STACK_SIZE);
            // Without a thread this one does more of it.
            let _ = b.spawn(|| self.wait());
        }
        job.help();
        let mut left = lock(&job.left);
        while *left > 0 {
            left = job.done.wait(left).unwrap_or_else(PoisonError::into_inner);
        }
        drop(left);
        assert!(!job.failed.load(Ordering::Relaxed), "{} failed", self.name);
    }

    fn wait(&self) {
        let mut state = lock(&self.state);
        loop {
            while let Some(job) = state.jobs.pop_front() {
                drop(state);
                job.help();
                drop(job);
                state = lock(&self.state);
            }
            state.waiting += 1;
            let (next, time) = self.news.wait_timeout(state, PATIENCE).unwrap_or_else(PoisonError::into_inner);
            state = next;
            state.waiting -= 1;
            if time.timed_out() && state.jobs.is_empty() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CREW: Crew = Crew::new("test");

    #[test]
    fn all_parts_are_done_once() {
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for n in 0..300 {
                        let done: Vec<AtomicUsize> = (0..n % 9).map(|_| AtomicUsize::new(0)).collect();
                        CREW.each(done.len(), &|i| {
                            done[i].fetch_add(1, Ordering::Relaxed);
                        });
                        assert!(done.iter().all(|d| d.load(Ordering::Relaxed) == 1));
                    }
                });
            }
        });
    }

    #[test]
    fn a_failure_is_passed_on() {
        let r = std::panic::catch_unwind(|| CREW.each(5, &|i| assert!(i != 3, "on purpose")));
        assert!(r.is_err());
        CREW.each(5, &|_| {});
    }
}
