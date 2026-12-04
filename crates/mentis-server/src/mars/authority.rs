//! Record-authoritative start grants, read before composition and rechecked by the start policy.

use std::path::{Path, PathBuf};

use mentis_record::pyjson::Py;
use mentis_record::write::{WriteError, Writer};

use crate::artifacts::{Rec, Stop};
use crate::turns::authority_for_start;

/// What a grant may call under the authority in force now (`web._authority_now`, then
/// `permitted`). Read through the writer, at its position; nothing is written.
pub(crate) fn permitted_now(
    writer: &Writer,
    root: PathBuf,
    scope: String,
    operations: Option<Vec<String>>,
    expectation: String,
) -> Result<(String, Vec<&'static str>), WriteError> {
    writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        crate::turns::permitted_now(&mut rec, &scope, operations.as_deref(), Some(&expectation))
            .map_err(|stop| match stop {
                Stop::Write(error) => error,
                Stop::Forward(detail) => WriteError::Refused {
                    detail: format!("native authority could not be confirmed: {detail}"),
                },
            })
    })
}

pub fn read(
    writer: &Writer,
    root: impl AsRef<Path>,
    expectation: impl Into<String>,
) -> Result<Py, String> {
    let root: PathBuf = root.as_ref().to_path_buf();
    let expectation = expectation.into();
    if expectation.is_empty() {
        return Err("a native authority read needs its request".into());
    }
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            authority_for_start(&mut rec, &expectation).map_err(|stop| match stop {
                Stop::Write(error) => error,
                Stop::Forward(detail) => mentis_record::write::WriteError::Refused {
                    detail: format!("native authority could not be confirmed: {detail}"),
                },
            })
        })
        .map_err(|error| format!("native authority could not be read: {error}"))
}
