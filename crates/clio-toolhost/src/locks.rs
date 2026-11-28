//! A `flock` taken without waiting, told apart from the instant a child holds a copy of it.
//!
//! A child this process forks keeps a copy of every open file until it execs, a lock's file
//! among them. `flock` belongs to the open file, not to who opened it: for that instant a lock a
//! thread here just let go is still held, by the child, and a plain non-blocking try by another
//! thread is refused as if another `clio` held it. Looks were skipped, runs taken for busy and
//! conversations for open elsewhere that way, now and then (and tests failed with them).

use std::fs::File;
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

/// How long a quick check asks again before a refusal counts as someone else's lock: far longer
/// than a fork takes to reach its exec, short enough for a check the interface makes.
pub const INSTANT: Duration = Duration::from_millis(50);

/// A lock on `f`, shared when `shared`, without waiting for whoever really holds it: `false` if
/// it is held. A refusal is asked again every few milliseconds for `patience` before it counts.
pub fn try_lock(f: &File, shared: bool, patience: Duration) -> bool {
    let op = if shared {
        FlockOperation::NonBlockingLockShared
    } else {
        FlockOperation::NonBlockingLockExclusive
    };
    let end = Instant::now() + patience;
    loop {
        if flock(f, op).is_ok() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
