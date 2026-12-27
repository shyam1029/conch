//! What a session has to tell the person: commands that finished and programs' notifications,
//! waiting for the app to take them.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use conch_vt::{DesktopNotification, MAX_NOTIFICATIONS};

use crate::commands::FinishedCommand;

/// A program's notifications closer together than this are dropped, so a loop printing them
/// can't bury the person.
const NOTIFICATION_INTERVAL: Duration = Duration::from_secs(1);

/// A program gets at most this many notifications in [`BUDGET_WINDOW`]. One that asks for more
/// is muted until it asks for none for that long, so it can't go on ringing all day.
const BUDGET: usize = 3;
const BUDGET_WINDOW: Duration = Duration::from_secs(60);

/// The most finished commands kept until they're taken (the newest).
const MAX_FINISHED: usize = 10;

/// What's waiting to be taken. Bounded, however much a program prints.
#[derive(Debug, Default)]
pub(crate) struct Notices {
    finished: VecDeque<FinishedCommand>,
    notifications: Vec<DesktopNotification>,
    /// When the recent notifications were accepted (at most [`BUDGET`]).
    accepted: VecDeque<Instant>,
    /// When a program last asked, accepted or not.
    asked: Option<Instant>,
    /// Over the budget, and not quiet since.
    muted: bool,
}

impl Notices {
    pub(crate) fn finished(&mut self, command: FinishedCommand) {
        if self.finished.len() >= MAX_FINISHED {
            self.finished.pop_front();
        }
        self.finished.push_back(command);
    }

    /// Queues a notification that arrived at `now`, unless it came too soon after the last one,
    /// the program is over its budget or too many are waiting.
    pub(crate) fn notify(&mut self, notification: DesktopNotification, now: Instant) {
        let within = |then: Instant, window| now.duration_since(then) < window;
        let quiet = self
            .asked
            .replace(now)
            .is_none_or(|last| !within(last, BUDGET_WINDOW));
        if quiet {
            self.muted = false;
        }
        while self
            .accepted
            .front()
            .is_some_and(|&then| !within(then, BUDGET_WINDOW))
        {
            self.accepted.pop_front();
        }
        self.muted |= self.accepted.len() >= BUDGET;
        let too_soon = self
            .accepted
            .back()
            .is_some_and(|&last| within(last, NOTIFICATION_INTERVAL));
        if self.muted || too_soon || self.notifications.len() >= MAX_NOTIFICATIONS {
            return;
        }
        self.accepted.push_back(now);
        self.notifications.push(notification);
    }

    pub(crate) fn take_finished(&mut self) -> Vec<FinishedCommand> {
        self.finished.drain(..).collect()
    }

    pub(crate) fn take_notifications(&mut self) -> Vec<DesktopNotification> {
        std::mem::take(&mut self.notifications)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use conch_vt::DesktopNotification;

    use super::*;

    fn note(body: &str) -> DesktopNotification {
        DesktopNotification {
            title: String::new(),
            body: body.to_owned(),
        }
    }

    #[test]
    fn a_program_gets_one_notification_a_second() {
        let mut notices = Notices::default();
        let start = Instant::now();
        for (ms, body) in [(0, "a"), (10, "b"), (999, "c"), (1000, "d")] {
            notices.notify(note(body), start + Duration::from_millis(ms));
        }
        assert_eq!(notices.take_notifications(), [note("a"), note("d")]);
        assert_eq!(notices.take_notifications().len(), 0);
    }

    #[test]
    fn what_is_waiting_is_capped() {
        let mut notices = Notices::default();
        let start = Instant::now();
        for n in 0..30_u64 {
            notices.notify(note(&n.to_string()), start + Duration::from_secs(61 * n));
            notices.finished(FinishedCommand {
                command: Some(n.to_string()),
                exit_code: Some(0),
                duration: Duration::ZERO,
            });
        }
        let notifications = notices.take_notifications();
        assert_eq!(
            (notifications.len(), notifications[0].body.as_str()),
            (10, "0")
        );
        let finished = notices.take_finished();
        assert_eq!(finished.len(), 10);
        assert_eq!(
            finished[9].command.as_deref(),
            Some("29"),
            "the newest are kept"
        );
    }

    /// Which of the notifications sent at these seconds get through.
    fn accepted(seconds: &[u64]) -> Vec<String> {
        let mut notices = Notices::default();
        let start = Instant::now();
        for &second in seconds {
            notices.notify(
                note(&second.to_string()),
                start + Duration::from_secs(second),
            );
        }
        notices
            .take_notifications()
            .into_iter()
            .map(|n| n.body)
            .collect()
    }

    #[test]
    fn a_program_gets_three_notifications_a_minute() {
        assert_eq!(accepted(&[0, 2, 4, 6, 8]), ["0", "2", "4"]);
        // Spread out, they keep coming.
        assert_eq!(accepted(&[0, 25, 50, 75, 100]).len(), 5);
    }

    #[test]
    fn a_program_over_the_budget_is_muted_until_it_is_quiet_for_a_minute() {
        // It never pauses for a minute, so nothing after the third gets through...
        assert_eq!(accepted(&[0, 1, 2, 3, 50, 100, 150]), ["0", "1", "2"]);
        // ...and after a minute without any, it may again.
        assert_eq!(accepted(&[0, 1, 2, 3, 63]), ["0", "1", "2", "63"]);
    }
}
