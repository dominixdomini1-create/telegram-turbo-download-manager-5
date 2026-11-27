//! Adaptive concurrency controller (pure logic, no I/O, fully deterministic & unit-testable).
//!
//! Strategy — a conservative hill climb with separated external budget & safety ceiling (V9-ADAPT-01 fixed):
//! 1. Start at `start` workers and measure one epoch of throughput.
//! 2. Raise the worker count by a small step; keep climbing only while throughput improves by at
//!    least `improve_threshold` (default 5%).
//! 3. When a step does not help, revert to the previous level and *settle* for `hold_epochs`
//!    epochs, then probe again (link conditions change).
//! 4. FloodWait, timeouts or a high failure rate immediately shrink the target (~25%), cap the
//!    temporary `safety_ceiling` at the reduced value, and enter `Phase::Cooldown`.
//! 5. If `set_max_workers()` raises `external_budget` while in `Cooldown`, the increase is stored in
//!    `pending_external_max` — FloodWait safety restrictions remain strictly respected during cooldown,
//!    and once cooldown expires the controller transitions cleanly to gradual `Probing` up to the
//!    new authorized `external_budget`.

use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct AdaptiveConfig {
    pub min: usize,
    pub max: usize,
    pub start: usize,
    pub improve_threshold: f64,
    pub failure_threshold: f64,
    pub hold_epochs: u32,
}

impl AdaptiveConfig {
    pub fn new(min: usize, start: usize, max: usize) -> Self {
        let min = min.max(1);
        let max = max.max(min);
        Self {
            min,
            max,
            start: start.clamp(min, max),
            improve_threshold: 0.05,
            failure_threshold: 0.10,
            hold_epochs: 5,
        }
    }
}

/// Measurements over one epoch.
#[derive(Debug, Clone, Default)]
pub struct EpochSample {
    pub bytes_per_sec: f64,
    pub requests: u64,
    pub failures: u64,
    pub timeouts: u64,
    pub flood: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Probing,
    Settled(u32),
    Cooldown(u32),
}

#[derive(Debug, Clone)]
pub struct AdaptiveController {
    cfg: AdaptiveConfig,
    /// Externally authorized worker budget from `WorkerBudgetGate`.
    external_budget: usize,
    /// Temporary safety ceiling enforced after FloodWait/timeouts/failures.
    safety_ceiling: usize,
    /// Pending external budget increase received while in `Phase::Cooldown`.
    pending_external_max: Option<usize>,
    current: usize,
    phase: Phase,
    /// (level, throughput) measured before the last increase.
    previous: Option<(usize, f64)>,
    best: BTreeMap<usize, f64>,
}

impl AdaptiveController {
    pub fn new(cfg: AdaptiveConfig) -> Self {
        let current = cfg.start;
        let max = cfg.max;
        Self {
            cfg,
            external_budget: max,
            safety_ceiling: max,
            pending_external_max: None,
            current,
            phase: Phase::Probing,
            previous: None,
            best: BTreeMap::new(),
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn effective_ceiling(&self) -> usize {
        self.external_budget
            .min(self.safety_ceiling)
            .max(self.cfg.min)
    }

    /// Updates the externally authorized worker budget live when `WorkerBudgetGate` changes (V9-ADAPT-01 fixed).
    /// - Decreases apply immediately to both `external_budget`, `safety_ceiling`, and `current`.
    /// - Increases during `Phase::Cooldown` are recorded in `pending_external_max` and applied only
    ///   after cooldown expires so FloodWait safety restrictions are never bypassed.
    pub fn set_max_workers(&mut self, new_max: usize) {
        let clamped = new_max.max(self.cfg.min);
        let grew = clamped > self.external_budget;
        self.external_budget = clamped;
        self.cfg.max = clamped;

        if grew {
            if matches!(self.phase, Phase::Cooldown(_)) {
                self.pending_external_max = Some(clamped);
            } else {
                self.safety_ceiling = self.safety_ceiling.max(clamped);
                self.pending_external_max = None;
                if matches!(self.phase, Phase::Settled(_)) {
                    self.phase = Phase::Probing;
                    self.previous = None;
                }
            }
        } else {
            if self.safety_ceiling > clamped {
                self.safety_ceiling = clamped;
            }
            if let Some(pending) = self.pending_external_max {
                if pending > clamped {
                    self.pending_external_max = Some(clamped);
                }
            }
            if self.current > clamped {
                self.current = clamped;
                self.previous = None;
            }
        }
    }

    fn step(&self) -> usize {
        if self.current < 4 {
            1
        } else {
            2
        }
    }

    /// Feed one deterministic epoch; returns the worker target to use for the next epoch.
    pub fn observe(&mut self, s: &EpochSample) -> usize {
        let fail_rate = if s.requests == 0 {
            0.0
        } else {
            s.failures as f64 / s.requests as f64
        };
        let unstable = s.flood || s.timeouts > 0 || fail_rate > self.cfg.failure_threshold;
        if unstable {
            let reduced = self
                .current
                .saturating_sub((self.current / 4).max(1))
                .max(self.cfg.min);
            self.safety_ceiling = reduced.min(self.external_budget).max(self.cfg.min);
            self.current = self.safety_ceiling;
            self.previous = None;
            self.phase = Phase::Cooldown(self.cfg.hold_epochs);
            return self.current;
        }

        let e = self.best.entry(self.current).or_insert(s.bytes_per_sec);
        *e = *e * 0.5 + s.bytes_per_sec * 0.5;

        match self.phase {
            Phase::Cooldown(left) => {
                if left <= 1 {
                    if let Some(pending) = self.pending_external_max.take() {
                        // Cooldown expired: lift safety ceiling to authorized budget and probe gradually.
                        self.safety_ceiling = pending.min(self.external_budget).max(self.cfg.min);
                        self.phase = Phase::Probing;
                        self.previous = None;
                    } else {
                        self.phase = Phase::Settled(self.cfg.hold_epochs);
                    }
                } else {
                    self.phase = Phase::Cooldown(left - 1);
                }
            }
            Phase::Settled(left) => {
                if left <= 1 {
                    self.phase = Phase::Probing;
                    self.previous = None;
                } else {
                    self.phase = Phase::Settled(left - 1);
                }
            }
            Phase::Probing => self.probe(s.bytes_per_sec),
        }
        self.current = self.current.min(self.effective_ceiling()).max(self.cfg.min);
        self.current
    }

    fn probe(&mut self, bps: f64) {
        let limit = self.effective_ceiling();
        match self.previous {
            Some((prev_level, prev_bps)) if prev_level < self.current => {
                if bps >= prev_bps * (1.0 + self.cfg.improve_threshold) {
                    self.climb(bps, limit);
                } else {
                    self.current = prev_level;
                    self.previous = None;
                    self.phase = Phase::Settled(self.cfg.hold_epochs);
                }
            }
            _ => self.climb(bps, limit),
        }
    }

    fn climb(&mut self, bps: f64, limit: usize) {
        if self.current >= limit {
            self.previous = None;
            self.phase = Phase::Settled(self.cfg.hold_epochs);
        } else {
            self.previous = Some((self.current, bps));
            self.current = (self.current + self.step()).min(limit);
        }
    }

    /// The smallest level whose measured throughput is within 3% of the best measured one.
    pub fn recommended(&self) -> usize {
        let top = self.best.values().cloned().fold(0.0, f64::max);
        self.best
            .iter()
            .find(|(_, &v)| v >= top * 0.97)
            .map(|(&k, _)| k)
            .unwrap_or(self.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(w: usize, per: f64, cap: f64) -> f64 {
        (w as f64 * per).min(cap) * 1e6
    }

    fn run(per: f64, cap: f64, start: usize, max: usize, epochs: usize) -> AdaptiveController {
        let mut c = AdaptiveController::new(AdaptiveConfig::new(1, start, max));
        for _ in 0..epochs {
            let bps = curve(c.current(), per, cap);
            c.observe(&EpochSample {
                bytes_per_sec: bps,
                requests: 100,
                ..Default::default()
            });
        }
        c
    }

    #[test]
    fn climbs_until_link_saturates_then_stops_below_max() {
        let c = run(1.5, 12.0, 2, 16, 12);
        assert!(
            (8..=10).contains(&c.current()),
            "settled at {}",
            c.current()
        );
        assert!(c.current() < 16, "must not blindly use the maximum");
        assert_eq!(c.recommended(), 8);
    }

    #[test]
    fn stays_low_when_one_connection_saturates_link() {
        let c = run(20.0, 12.0, 2, 16, 12);
        assert!(c.current() <= 2, "settled at {}", c.current());
    }

    #[test]
    fn flood_shrinks_and_caps_ceiling() {
        let mut c = run(1.5, 30.0, 2, 16, 8);
        let before = c.current();
        assert!(before >= 6);
        c.observe(&EpochSample {
            bytes_per_sec: 1e6,
            requests: 10,
            flood: true,
            ..Default::default()
        });
        assert!(c.current() < before);
        assert!(matches!(c.phase(), Phase::Cooldown(_)));
        for _ in 0..30 {
            let bps = curve(c.current(), 1.5, 30.0);
            c.observe(&EpochSample {
                bytes_per_sec: bps,
                requests: 100,
                ..Default::default()
            });
        }
        assert!(
            c.current() < before,
            "ceiling lost: {} vs {}",
            c.current(),
            before
        );
    }

    /// Deterministic V9-ADAPT-01 regression test (zero sleeps):
    /// Start at 4 -> FloodWait -> Cooldown -> raise external budget to 12 ->
    /// safety ceiling stays respected during Cooldown -> cooldown expires ->
    /// controller gradually probes above 4 without ever exceeding 12.
    #[test]
    fn cooldown_defers_external_budget_increase_then_probes_gradually() {
        let mut cfg = AdaptiveConfig::new(1, 4, 4);
        cfg.hold_epochs = 3;
        let mut c = AdaptiveController::new(cfg);
        assert_eq!(c.current(), 4);

        // Trigger FloodWait -> enters Cooldown(3) with safety_ceiling = 3
        c.observe(&EpochSample {
            bytes_per_sec: 4e6,
            requests: 20,
            flood: true,
            ..Default::default()
        });
        assert_eq!(c.phase(), Phase::Cooldown(3));
        assert_eq!(c.current(), 3);
        assert_eq!(c.effective_ceiling(), 3);

        // Increase external budget to 12 while in Cooldown
        c.set_max_workers(12);
        // Must STILL respect safety ceiling (3) during remaining cooldown epochs
        for expected_left in [2u32, 1u32] {
            let target = c.observe(&EpochSample {
                bytes_per_sec: curve(c.current(), 2.0, 30.0),
                requests: 50,
                ..Default::default()
            });
            assert_eq!(c.phase(), Phase::Cooldown(expected_left));
            assert!(target <= 3, "bypassed cooldown safety ceiling: {target}");
        }

        // Final cooldown epoch expires -> transitions to Probing with ceiling lifted to 12
        let target = c.observe(&EpochSample {
            bytes_per_sec: curve(c.current(), 2.0, 30.0),
            requests: 50,
            ..Default::default()
        });
        assert_eq!(c.phase(), Phase::Probing);
        assert_eq!(c.effective_ceiling(), 12);
        assert_eq!(
            target, 3,
            "must not jump instantaneously to 12 on cooldown exit"
        );

        // Subsequent healthy epochs probe gradually above 4 and never exceed 12
        let mut saw_above_4 = false;
        for _ in 0..10 {
            let prev = c.current();
            let next = c.observe(&EpochSample {
                bytes_per_sec: curve(prev, 2.0, 30.0),
                requests: 50,
                ..Default::default()
            });
            assert!(next <= 12, "exceeded external budget: {next}");
            assert!(
                next <= prev + 2,
                "probing step too aggressive: {prev} -> {next}"
            );
            if next > 4 {
                saw_above_4 = true;
            }
        }
        assert!(
            saw_above_4,
            "controller failed to probe above 4 after cooldown expired"
        );
    }

    #[test]
    fn timeouts_and_failures_reduce_but_respect_minimum() {
        let mut c = AdaptiveController::new(AdaptiveConfig::new(2, 4, 16));
        for _ in 0..20 {
            c.observe(&EpochSample {
                bytes_per_sec: 1e6,
                requests: 10,
                failures: 5,
                ..Default::default()
            });
        }
        assert_eq!(c.current(), 2);
        let mut c = AdaptiveController::new(AdaptiveConfig::new(1, 8, 16));
        c.observe(&EpochSample {
            bytes_per_sec: 1e6,
            requests: 10,
            timeouts: 1,
            ..Default::default()
        });
        assert_eq!(c.current(), 6);
    }

    #[test]
    fn reprobes_after_settling() {
        let mut c = AdaptiveController::new(AdaptiveConfig::new(1, 2, 16));
        let mut cap = 6.0;
        for i in 0..60 {
            if i == 30 {
                cap = 24.0;
            }
            let bps = curve(c.current(), 1.5, cap);
            c.observe(&EpochSample {
                bytes_per_sec: bps,
                requests: 100,
                ..Default::default()
            });
        }
        assert!(c.current() >= 12, "did not re-probe, at {}", c.current());
    }
}
