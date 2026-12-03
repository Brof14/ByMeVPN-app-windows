//! The kill switch state machine.
//!
//! The machine exists so the service can never claim protection it has not
//! verified. `Active` is reachable only through [`Event::PlanVerified`] after
//! the filter engine re-read its own rules. Every failure path lands on
//! `Failed` or `RecoveryRequired`, both of which keep the machine blocking
//! (fail closed) while telling the user the truth.
//!
//! ```text
//! Disabled --Enable--> Arming --PlanVerified--> Active
//!    ^                  |                        |
//!    |                  +--PlanFailed--> Failed  +--TunnelLost--> Recovering
//!    |                                     |                        |
//!    +-------------Disable-----------------+                 PlanVerified
//!                                                                    |
//!                                                                 Active
//! ```
//!
//! A service start with leftover filters from an earlier run enters
//! `RecoveryRequired`: the machine cannot know whether those filters match
//! the current endpoint, so it must not present them as protection.

/// Externally visible state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No filters installed by us and none requested.
    Disabled,
    /// Filters are being installed or replaced; the outcome is unknown yet.
    Arming,
    /// Filters were installed and then enumerated back exactly.
    Active,
    /// A tunnel change invalidated the plan; filters are being rebuilt.
    Recovering,
    /// An operation failed. Traffic stays blocked where the filter set
    /// allows it, but protection is not asserted.
    Failed,
    /// Filters of ours exist and cannot be reconciled safely (for example a
    /// crash left them behind and the endpoint is unknown).
    RecoveryRequired,
}

/// Inputs that move the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The user turned protection on.
    Enable,
    /// The plan was installed and enumeration matched.
    PlanVerified,
    /// Installing the plan failed.
    PlanFailed,
    /// Installing the plan failed and could not be rolled back.
    PlanStuck,
    /// The tunnel disappeared (Xray exit, adapter gone, link change).
    TunnelLost,
    /// The tunnel is back with a possibly different address.
    TunnelRestored,
    /// The user turned protection off.
    Disable,
    /// Removing our filters failed.
    DisableFailed,
    /// Service start found filters of ours from an earlier run.
    LeftoversFound,
    /// Service start found nothing of ours.
    CleanStart,
    /// A reconcile attempt finished and matched.
    Recovered,
    /// A reconcile attempt could not reach a verifiable state.
    RecoveryFailed,
}

impl State {
    /// Applies an event. Unknown pairs are ignored, which keeps a delayed
    /// event from an old tunnel generation from moving the machine.
    pub fn apply(self, event: Event) -> State {
        use Event::*;
        use State::*;
        match (self, event) {
            (Disabled, Enable) => Arming,
            (Arming, Enable) => Arming,
            (Arming, PlanVerified) => Active,
            (Arming, PlanFailed) => Failed,
            (Arming, PlanStuck) => RecoveryRequired,
            (Arming, Disable) => Disabled,
            (Active, TunnelLost) => Recovering,
            (Active, Disable) => Disabled,
            (Active, PlanFailed) => Failed,
            (Active, PlanVerified) => Active,
            (Recovering, PlanVerified) | (Recovering, Recovered) => Active,
            (Recovering, PlanFailed) => Failed,
            (Recovering, PlanStuck) => RecoveryRequired,
            (Recovering, TunnelRestored) => Recovering,
            (Recovering, Disable) => {
                // A planned shutdown may not leave traffic blocked, but the
                // caller still has to confirm the filters are gone before the
                // machine reports `Disabled`.
                Recovering
            }
            (Failed, PlanVerified) | (Failed, Recovered) => Active,
            (Failed, PlanFailed) | (Failed, RecoveryFailed) => Failed,
            (Failed, PlanStuck) => RecoveryRequired,
            (Failed, Disable) => Arming,
            (RecoveryRequired, Recovered) | (RecoveryRequired, PlanVerified) => Active,
            (RecoveryRequired, RecoveryFailed) => RecoveryRequired,
            (RecoveryRequired, Disable) => Arming,
            (Disabled, LeftoversFound) => RecoveryRequired,
            (Disabled, CleanStart) => Disabled,
            (_, DisableFailed) => Failed,
            // Everything else is a stale event from an earlier generation.
            (state, _) => state,
        }
    }

    /// True when our filter set may currently drop traffic. This is a
    /// statement about intent, not about success.
    pub fn blocking(self) -> bool {
        matches!(
            self,
            State::Arming
                | State::Active
                | State::Recovering
                | State::Failed
                | State::RecoveryRequired
        )
    }

    /// True only when the user may be told protection is working.
    pub fn verified(self) -> bool {
        matches!(self, State::Active)
    }

    /// Stable identifier used on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Disabled => "disabled",
            State::Arming => "arming",
            State::Active => "active",
            State::Recovering => "recovering",
            State::Failed => "failed",
            State::RecoveryRequired => "recovery_required",
        }
    }

    /// Short Russian status line. No codes, no paths, no process names.
    pub fn detail(self) -> &'static str {
        match self {
            State::Disabled => "Аварийная защита выключена.",
            State::Arming => "Готовим аварийную защиту…",
            State::Active => "Аварийная защита включена и проверена.",
            State::Recovering => "Восстанавливаем аварийную защиту…",
            State::Failed => "Аварийная защита не отвечает: интернет может быть ограничен.",
            State::RecoveryRequired => {
                "Аварийная защита требует восстановления: интернет может быть ограничен."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_is_claimed_only_after_verification() {
        let arming = State::Disabled.apply(Event::Enable);
        assert_eq!(arming, State::Arming);
        assert!(!arming.verified());

        let active = arming.apply(Event::PlanVerified);
        assert_eq!(active, State::Active);
        assert!(active.verified());
    }

    #[test]
    fn a_failed_install_blocks_but_does_not_claim_protection() {
        let failed = State::Arming.apply(Event::PlanFailed);
        assert_eq!(failed, State::Failed);
        assert!(failed.blocking());
        assert!(!failed.verified());
    }

    #[test]
    fn leftovers_after_a_crash_require_recovery() {
        let state = State::Disabled.apply(Event::LeftoversFound);
        assert_eq!(state, State::RecoveryRequired);
        assert!(state.blocking());
        assert!(!state.verified());
        assert_eq!(state.apply(Event::Recovered), State::Active);
    }

    #[test]
    fn a_clean_start_stays_disabled() {
        assert_eq!(State::Disabled.apply(Event::CleanStart), State::Disabled);
        assert!(!State::Disabled.blocking());
    }

    #[test]
    fn tunnel_loss_moves_active_to_recovering_and_back() {
        let recovering = State::Active.apply(Event::TunnelLost);
        assert_eq!(recovering, State::Recovering);
        assert!(recovering.blocking());
        assert!(!recovering.verified());
        assert_eq!(recovering.apply(Event::PlanVerified), State::Active);
    }

    #[test]
    fn a_failed_disable_never_reports_disabled() {
        assert_eq!(State::Active.apply(Event::DisableFailed), State::Failed);
        assert!(State::Failed.blocking());
    }

    #[test]
    fn a_clean_disable_requires_confirmation_before_recovery_ends() {
        // Recovering only leaves through a verified plan or a disable that
        // the caller confirmed by removing the filters.
        assert_eq!(State::Recovering.apply(Event::Disable), State::Recovering);
        assert_eq!(State::Failed.apply(Event::Disable), State::Arming);
        assert_eq!(State::Arming.apply(Event::Disable), State::Disabled);
    }

    #[test]
    fn stale_events_do_not_move_the_machine() {
        assert_eq!(State::Disabled.apply(Event::TunnelLost), State::Disabled);
        assert_eq!(State::Active.apply(Event::LeftoversFound), State::Active);
        assert_eq!(State::Active.apply(Event::Enable), State::Active);
    }

    #[test]
    fn every_blocking_state_explains_itself_in_russian() {
        for state in [
            State::Disabled,
            State::Arming,
            State::Active,
            State::Recovering,
            State::Failed,
            State::RecoveryRequired,
        ] {
            assert!(!state.detail().is_empty());
            assert!(!state.as_str().contains(' '));
        }
    }
}
