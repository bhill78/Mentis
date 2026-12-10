//! The names of the acts a consent-narrowing restart recorded, and what a restarted run was told.
//!
//! Earlier releases watched runs holding compiled permission rules and cancelled and restarted a
//! run when the consent those rules came from narrowed (`execution-restart-asked`, then
//! `work-restarted` or `restart-held`). Execution simplification (2026-12-10) removed that watch:
//! a runtime's native tools are no longer decided per call by Mentis, so no rules go stale. The
//! acts stay readable in history, and a request restarted before the change is still composed
//! with its notice ([`notice`], `admission.rs`).

pub const RESTART_ASKED: &str = "execution-restart-asked";
pub const RESTARTED: &str = "work-restarted";
pub const RESTART_HELD: &str = "restart-held";

/// What the fresh run of a restarted request is told first.
pub fn notice(restarted: &str) -> String {
    format!(
        "Your previous session of this work was stopped ({restarted}) because the owner narrowed what it may do without asking. Continue the work under the consent stated below; check what the previous session already did before redoing it, and end your run with a written report."
    )
}
