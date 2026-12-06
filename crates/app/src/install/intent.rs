//! The intent, config-tracking and note-once logic both install flows
//! share, pure.
//!
//! [`IntentTracker`] keeps, for the last attempt started:
//!
//! - the intent: turn "Mic to call" on for the target the button was
//!   clicked for, once the device is there. A target change, or the mic
//!   turned off, withdraws it, and it never outlives the process;
//! - the target the attempt is tracked for: `None` once the committed
//!   target moved away from it, for good, since the presence the flow is
//!   told from then on is another device's;
//! - the attempt the post-install note was armed for, so it is armed at
//!   most once per attempt and no later event of that attempt undoes a
//!   dismissal;
//! - the committed `[mic]` target and `enabled`, as last told.
//!
//! Attempt numbers start at 1. Attempt 0 ([`NO_ATTEMPT`]) is none started
//! (and the VB-CABLE startup cleanup's): it is never untracked, and no note
//! is ever armed for it.

use crate::config::DeviceTarget;

/// The attempt number before any attempt started (also the VB-CABLE
/// startup cleanup's).
pub const NO_ATTEMPT: u64 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Intent {
    attempt: u64,
    target: DeviceTarget,
}

/// What a committed config change did to the tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConfigChange {
    /// The committed target moved away from the tracked attempt's target:
    /// its result is no longer tracked.
    pub tracking_lost: bool,
    /// The committed target differs from the one last told.
    pub committed_moved: bool,
}

/// The intent and the tracking of the last attempt. See the module docs.
#[derive(Debug, Default)]
pub struct IntentTracker {
    intent: Option<Intent>,
    /// The committed `[mic]` target and `enabled`, as last told.
    config: Option<(DeviceTarget, bool)>,
    /// The target the last attempt was started for, while its result is
    /// tracked.
    attempt_target: Option<DeviceTarget>,
    /// The attempt the post-install note was armed for.
    note_armed: Option<u64>,
}

impl IntentTracker {
    pub fn new() -> IntentTracker {
        IntentTracker::default()
    }

    /// The button started `attempt` for `target`, with the mic `enabled`:
    /// records the intent and tracks the attempt's result for `target`.
    pub fn started(&mut self, attempt: u64, target: DeviceTarget, enabled: bool) {
        self.intent = Some(Intent {
            attempt,
            target: target.clone(),
        });
        self.attempt_target = Some(target.clone());
        self.config = Some((target, enabled));
    }

    /// The committed `[mic]` target and `enabled` (after every edit, tray
    /// toggle and reload). A target change, or the mic turned off,
    /// withdraws the intent; a move away from the tracked attempt's target
    /// stops tracking it for good.
    pub fn config_changed(&mut self, target: DeviceTarget, enabled: bool) -> ConfigChange {
        let was_enabled = self.config.as_ref().is_some_and(|(_, on)| *on);
        let target_moved = self.intent.as_ref().is_some_and(|i| i.target != target);
        if target_moved || (was_enabled && !enabled) {
            self.intent = None;
        }
        let committed_moved = self.config.as_ref().is_some_and(|(t, _)| *t != target);
        let tracking_lost = self.attempt_target.as_ref().is_some_and(|t| *t != target);
        if tracking_lost {
            self.attempt_target = None;
        }
        self.config = Some((target, enabled));
        ConfigChange {
            tracking_lost,
            committed_moved,
        }
    }

    /// The device of `attempt` is there: takes the intent, and says whether
    /// to turn the mic on: the intent was `attempt`'s, the committed target
    /// is still its target, and the mic is off.
    pub fn take_enable(&mut self, attempt: u64) -> bool {
        let Some(intent) = self.intent.take() else {
            return false;
        };
        intent.attempt == attempt
            && self
                .config
                .as_ref()
                .is_some_and(|(target, enabled)| *target == intent.target && !enabled)
    }

    /// Whether to arm the post-install note for `attempt` now: it is a real
    /// attempt, still tracked, and the note was not armed for it yet (it
    /// then counts as armed).
    pub fn arm_note_once(&mut self, attempt: u64) -> bool {
        if attempt == NO_ATTEMPT || self.untracked(attempt) || self.note_armed == Some(attempt) {
            return false;
        }
        self.note_armed = Some(attempt);
        true
    }

    /// Whether `attempt`'s result is no longer tracked: it is a real
    /// attempt, and the committed target moved away from its target.
    pub fn untracked(&self, attempt: u64) -> bool {
        attempt != NO_ATTEMPT && self.attempt_target.is_none()
    }

    /// Withdraws the intent (the attempt failed or its result was shown).
    pub fn drop_intent(&mut self) {
        self.intent = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pattern: &str) -> DeviceTarget {
        DeviceTarget {
            pattern: pattern.to_owned(),
            prefer: None,
            explicit: false,
        }
    }

    #[test]
    fn the_intent_enables_once_for_its_attempt() {
        let mut tracker = IntentTracker::new();
        tracker.config_changed(target("A"), false);
        tracker.started(1, target("A"), false);
        assert!(!tracker.untracked(1));
        assert!(!tracker.take_enable(2));
        // Taken by the wrong attempt: gone.
        assert!(!tracker.take_enable(1));

        tracker.started(2, target("A"), false);
        assert!(tracker.take_enable(2));
        assert!(!tracker.take_enable(2));
    }

    #[test]
    fn no_enable_with_the_mic_already_on() {
        let mut tracker = IntentTracker::new();
        tracker.started(1, target("A"), true);
        assert!(!tracker.take_enable(1));
    }

    #[test]
    fn a_target_change_withdraws_the_intent_and_the_tracking() {
        let mut tracker = IntentTracker::new();
        tracker.started(1, target("A"), false);
        assert_eq!(
            tracker.config_changed(target("A"), false),
            ConfigChange::default()
        );
        assert_eq!(
            tracker.config_changed(target("B"), false),
            ConfigChange {
                tracking_lost: true,
                committed_moved: true,
            }
        );
        assert!(tracker.untracked(1));
        // Coming back does not track the attempt again.
        assert_eq!(
            tracker.config_changed(target("A"), false),
            ConfigChange {
                tracking_lost: false,
                committed_moved: true,
            }
        );
        assert!(tracker.untracked(1));
        assert!(!tracker.take_enable(1));
        assert!(!tracker.arm_note_once(1));
    }

    #[test]
    fn turning_the_mic_off_withdraws_the_intent_only() {
        let mut tracker = IntentTracker::new();
        tracker.started(1, target("A"), false);
        // Turned on by hand, then off: the intent is gone.
        tracker.config_changed(target("A"), true);
        tracker.config_changed(target("A"), false);
        assert!(!tracker.untracked(1));
        assert!(!tracker.take_enable(1));
        assert!(tracker.arm_note_once(1));
    }

    #[test]
    fn drop_intent_keeps_the_tracking() {
        let mut tracker = IntentTracker::new();
        tracker.started(1, target("A"), false);
        tracker.drop_intent();
        assert!(!tracker.take_enable(1));
        assert!(!tracker.untracked(1));
    }

    #[test]
    fn the_note_is_armed_once_per_real_attempt() {
        let mut tracker = IntentTracker::new();
        assert!(!tracker.untracked(NO_ATTEMPT));
        assert!(!tracker.arm_note_once(NO_ATTEMPT));
        tracker.started(1, target("A"), false);
        assert!(tracker.arm_note_once(1));
        assert!(!tracker.arm_note_once(1));
        tracker.started(2, target("A"), false);
        assert!(tracker.arm_note_once(2));
    }
}
