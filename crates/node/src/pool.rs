//! Threads for blocking work. The pool grows on demand, so a job that blocks for long (a slow
//! read, a child's stdin) does not hold up the others; idle threads go away.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;
const MAX_THREADS: usize = 256;

struct Pool {
    jobs: VecDeque<Job>,
    threads: usize,
    idle: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { jobs: VecDeque::new(), threads: 0, idle: 0 });
static WAKE: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `job` on some pool thread soon.
pub fn submit(job: impl FnOnce() + Send + 'static) {
    let mut p = lock();
    p.jobs.push_back(Box::new(job));
    if p.idle >= p.jobs.len() {
        WAKE.notify_one();
    } else if p.threads < MAX_THREADS
        && std::thread::Builder::new().name("nw-pool".into()).spawn(work).is_ok()
    {
        p.threads += 1;
    }
}

fn work() {
    let mut p = lock();
    loop {
        if let Some(job) = p.jobs.pop_front() {
            drop(p);
            // A panicking job must not shrink the pool for good.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            p = lock();
            continue;
        }
        p.idle += 1;
        let (guard, timeout) =
            WAKE.wait_timeout(p, Duration::from_secs(10)).unwrap_or_else(PoisonError::into_inner);
        p = guard;
        p.idle -= 1;
        if timeout.timed_out() && p.jobs.is_empty() {
            p.threads -= 1;
            return;
        }
    }
}
