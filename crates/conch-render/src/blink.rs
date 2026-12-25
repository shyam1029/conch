//! Cursor blinking: on for one interval, off for the next, restarting (on) whenever the cursor
//! moves or the window gains focus, so the cursor is visible while you type.

use std::time::{Duration, Instant};

/// The blink phase, measured from the last restart.
#[derive(Debug, Clone, Copy)]
pub struct BlinkTimer {
    interval: Duration,
    start: Instant,
}

impl BlinkTimer {
    /// The usual macOS interval: about half a second on, half a second off.
    pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(530);

    /// A timer starting (in the on phase) at `now`. A zero `interval` is treated as 1 ms.
    pub fn new(interval: Duration, now: Instant) -> Self {
        Self {
            interval: interval.max(Duration::from_millis(1)),
            start: now,
        }
    }

    /// Restarts in the on phase.
    pub fn restart(&mut self, now: Instant) {
        self.start = now;
    }

    /// Whether the cursor is shown at `now`.
    pub fn is_on(&self, now: Instant) -> bool {
        self.phases(now).is_multiple_of(2)
    }

    /// When the phase next changes after `now`.
    pub fn next_change(&self, now: Instant) -> Instant {
        let next = self.phases(now).saturating_add(1);
        let nanos = self.interval.as_nanos().saturating_mul(next);
        let offset = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        self.start
            .checked_add(offset)
            .unwrap_or(now + self.interval)
    }

    /// Whole intervals elapsed since the start (0 before it).
    fn phases(&self, now: Instant) -> u128 {
        now.saturating_duration_since(self.start).as_nanos() / self.interval.as_nanos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn alternates_on_and_off_each_interval() {
        let t0 = Instant::now();
        let timer = BlinkTimer::new(100 * MS, t0);
        assert!(timer.is_on(t0));
        assert!(timer.is_on(t0 + 99 * MS));
        assert!(!timer.is_on(t0 + 100 * MS));
        assert!(!timer.is_on(t0 + 199 * MS));
        assert!(timer.is_on(t0 + 200 * MS));
    }

    #[test]
    fn next_change_is_the_end_of_the_current_interval() {
        let t0 = Instant::now();
        let timer = BlinkTimer::new(100 * MS, t0);
        assert_eq!(timer.next_change(t0), t0 + 100 * MS);
        assert_eq!(timer.next_change(t0 + 150 * MS), t0 + 200 * MS);
    }

    #[test]
    fn restarting_turns_it_on_again() {
        let t0 = Instant::now();
        let mut timer = BlinkTimer::new(100 * MS, t0);
        assert!(!timer.is_on(t0 + 150 * MS));
        timer.restart(t0 + 150 * MS);
        assert!(timer.is_on(t0 + 150 * MS));
        assert_eq!(timer.next_change(t0 + 150 * MS), t0 + 250 * MS);
    }

    #[test]
    fn a_zero_interval_does_not_divide_by_zero() {
        let t0 = Instant::now();
        let timer = BlinkTimer::new(Duration::ZERO, t0);
        let _ = timer.is_on(t0 + 5 * MS);
        assert!(timer.next_change(t0) > t0);
    }
}
