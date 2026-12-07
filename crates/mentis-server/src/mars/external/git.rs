//! Fail-closed Git adapter. No execution boundary has been verified on any platform.
//!
//! Git opens config, includes, gitdir/commondir, objects, indexes and worktrees itself.
//! Canonicalizing paths before launch (even with pinned metadata handles) cannot confine
//! those later opens against concurrent replacement. Disabling hooks/fsmonitor, clearing
//! the environment, process groups and deadlines do not supply filesystem isolation.
//! Consequently this implementation performs **no filesystem or subprocess operations**,
//! even for an apparently ordinary, read-only or operator-owned repository. It does not
//! probe Git availability, discover lanes, parse HEAD files or inspect source contents.
//!
//! Integration seam (owned by EC1/integrator): export `pub mod git;` from `external`,
//! call `collect` only for admitted `Config::active` Git bindings inside a cycle permit,
//! and retain `Binding::collection_state() == Unsupported`. This module uses the existing
//! path-free EC1 report contract; no config/types change or extra file door is required.
//! The caller supplies informational observation time; receipt time still governs age.
//!
//! Enabling real collection requires a separately implemented and reviewed read-only OS
//! execution boundary covering all approved worktree **and Git/admin** roots, executable
//! trust, no network/helper/hook execution, race-resistant root admission, bounded stdout
//! and stderr before allocation, subprocess deadline/cleanup and cycle-budget accounting.
//! It also requires the config/type owner to add approved admin/worktree bindings and
//! branch/bare/locked/prunable fields. There is deliberately no boolean, environment
//! switch, executable argument, runner callback or canonicalize-then-execute fallback
//! that callers can use to assert confinement. Windows/Linux collection is unsupported;
//! tests of this refusal must not be described as verification of confined Git execution.

use super::{Budget, config::Binding, types::*};
use std::time::Instant;

/// Emit an explicit unsupported source, never a successful empty repository inventory.
///
/// The local root and label are neither inspected nor copied into the report. Zero
/// input bytes and zero rows are consumed; the only cloned string is a bounded source
/// id. The existing cycle deadline/limits still apply before constructing the result.
/// Errors contain no paths, source contents, environment values or subprocess output.
pub fn collect(
    binding: &Binding,
    budget: &mut Budget,
    observed_at: u64,
) -> Result<SourceReport, Error> {
    budget.charge(0, 0, Instant::now())?;
    if binding.adapter != Adapter::GitV1 || !safe_id(&binding.source_id) {
        return Err(Error::Malformed);
    }
    Ok(SourceReport {
        source_id: binding.source_id.clone(),
        adapter: Adapter::GitV1,
        observed_at,
        state: SourceState::Unsupported,
        truncated: false,
        // Unknown, not zero: the repository has not been enumerated.
        more: None,
        records: Vec::new(),
    })
}
