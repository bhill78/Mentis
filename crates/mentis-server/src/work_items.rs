//! The kept current work's items (`work_overview.project`), projected beside the writer.
//!
//! Built in steps (`docs/rust/M3-REMAINING.md`, "`work_overview`: what it needs"). Today: a
//! trunk's status as an item reads it ([`trunk_status_json`], `work.trunk_status`), read through
//! [`crate::artifacts::Rec::reading`] so it is the same reading `claim_resumption` does.

use std::path::Path;

use mentis_record::ReadScope;
use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Rec, Stop};
use crate::resumption::status::{Observed, trunk_status};

/// `trunk_status(cv, expectation, viewer=viewer, runtime=RUNTIME)`'s `state`, `you_owe`,
/// `children`, `last_act` and the carrier's Participant, as JSON with Python's spelling, at
/// `scope`'s position. `Err` says why Python words it.
pub fn trunk_status_json(
    scope: &mut dyn ReadScope,
    root: &Path,
    expectation: &str,
    viewer: Option<&str>,
    now: f64,
) -> Result<String, String> {
    let mut rec = Rec::reading(scope, root);
    match trunk_status(&mut rec, expectation, viewer, &Observed::none(), now) {
        Ok(st) => Ok(pyjson::dict([
            ("state", st.state),
            ("you_owe", st.you_owe),
            ("children", st.children),
            ("last_act", st.last_act),
            ("carrier", Py::opt_str(st.carrier.as_deref())),
        ])
        .dumps()),
        Err(Stop::Forward(why)) => Err(why.to_owned()),
        Err(Stop::Write(error)) => Err(error.to_string()),
    }
}
