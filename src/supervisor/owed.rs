//! What this supervisor still owes its clients. It ends only when each request it
//! was asked is answered: a connection that closes without a word says neither how
//! the sandbox ended nor that it did.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// How long a client that has connected may take to say what it wants.
pub const TO_ASK: Duration = Duration::from_secs(1);
/// How long the end waits for the last answers, in all: on Windows the next
/// supervisor has the pipe's name only once this process is gone.
const LAST_ANSWERS: Duration = Duration::from_secs(5);
/// For a connection that nobody has taken from the endpoint yet.
const QUIET: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
enum Owes {
    /// It has not asked yet: waited for until then.
    AskedUntil(Instant),
    Answer,
}

static OWED: Mutex<Vec<(u64, Owes)>> = Mutex::new(Vec::new());

fn owed() -> MutexGuard<'static, Vec<(u64, Owes)>> {
    OWED.lock().unwrap_or_else(|e| e.into_inner())
}

/// One client's connection, for as long as it is held.
pub struct Owed(u64);

impl Owed {
    /// Of a connection that was just accepted.
    pub fn accepted() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let one = Self(NEXT.fetch_add(1, Ordering::Relaxed));
        one.set(Some(Owes::AskedUntil(Instant::now() + TO_ASK)));
        one
    }

    fn set(&self, owes: Option<Owes>) {
        let mut all = owed();
        all.retain(|(id, _)| *id != self.0);
        all.extend(owes.map(|o| (self.0, o)));
    }

    /// It was greeted: its request comes next.
    pub fn greeted(&self) {
        self.set(Some(Owes::AskedUntil(Instant::now() + TO_ASK)));
    }

    /// It asked for something that has one answer.
    pub fn asked(&self) {
        self.set(Some(Owes::Answer));
    }

    /// It has its answer. After the greeting its request comes next.
    pub fn answered(&self, greeting: bool) {
        match greeting {
            true => self.greeted(),
            false => self.nothing(),
        }
    }

    /// Nothing, or a stream that ends when its client says so.
    pub fn nothing(&self) {
        self.set(None);
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        self.nothing();
    }
}

/// The end of the sandbox is written: give the last answers, before this process ends
/// or removes the sandbox's folder.
pub fn answer_all() {
    static UNTIL: OnceLock<Instant> = OnceLock::new();
    settle(*UNTIL.get_or_init(|| Instant::now() + LAST_ANSWERS));
}

fn settle(end: Instant) {
    let mut quiet_since = None;
    while Instant::now() < end {
        let now = Instant::now();
        let open = owed().iter().any(|(_, o)| match o {
            Owes::Answer => true,
            Owes::AskedUntil(until) => *until > now,
        });
        if open {
            quiet_since = None;
        } else if now - *quiet_since.get_or_insert(now) >= QUIET {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end waits for a request that is being answered and for one that may still
    /// come, but not for ever.
    #[test]
    fn the_end_waits_for_the_answers_it_owes() {
        let ms = Duration::from_millis;
        // (Other tests of this process have connections too: only the least is sure.)
        let took = |owes: Owes, held: Duration| {
            let one = Owed::accepted();
            one.set(Some(owes));
            let start = Instant::now();
            let t = std::thread::spawn(move || {
                std::thread::sleep(held);
                drop(one);
            });
            settle(start + ms(1500));
            let took = start.elapsed();
            t.join().unwrap();
            took
        };
        assert!(took(Owes::Answer, ms(700)) >= ms(700));
        assert!((ms(1500)..ms(2500)).contains(&took(Owes::Answer, ms(3000))));
        let soon = Owes::AskedUntil(Instant::now() + Duration::from_secs(60));
        assert!(took(soon, ms(500)) >= ms(500));
    }
}
