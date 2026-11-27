//! Shared FloodWait gate. Telegram's flood limits apply to the account, so when any worker sees
//! `FLOOD_WAIT_X` every worker of the job stops issuing requests until the server-provided time
//! has elapsed. The chunk queue is untouched, so nothing is lost and nothing is re-requested early.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct FloodGate {
    until: Mutex<Option<Instant>>,
    triggers: std::sync::atomic::AtomicU64,
}

impl FloodGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Extend the pause to at least `seconds` from now.
    pub fn trigger(&self, seconds: u64) {
        let new = Instant::now() + Duration::from_secs(seconds);
        let mut g = self.until.lock().unwrap();
        if g.map_or(true, |cur| new > cur) {
            *g = Some(new);
        }
        self.triggers
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Time left to wait, if the gate is closed.
    pub fn remaining(&self) -> Option<Duration> {
        let mut g = self.until.lock().unwrap();
        match *g {
            Some(t) => {
                let now = Instant::now();
                if t > now {
                    Some(t - now)
                } else {
                    *g = None;
                    None
                }
            }
            None => None,
        }
    }

    pub fn triggers(&self) -> u64 {
        self.triggers.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_opens_after_deadline_and_never_shortens() {
        let g = FloodGate::new();
        assert!(g.remaining().is_none());
        g.trigger(10);
        let r1 = g.remaining().unwrap();
        g.trigger(1); // a shorter wait must not shorten the pause
        assert!(g.remaining().unwrap() > Duration::from_secs(8));
        assert!(r1 <= Duration::from_secs(10));
        assert_eq!(g.triggers(), 2);
    }
}
