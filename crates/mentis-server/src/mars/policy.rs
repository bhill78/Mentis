//! Record-authoritative admission for a native M4 start.
//!
//! This first policy owns the positively unmanaged path: work not routed through the Fluid request
//! door and not in a Magnet-owned Conversation. Those requests can be delegated work, continuation
//! work and recovery work. Fluid-routed and Magnet-managed work is refused until its frozen-context,
//! consent and reservation-audit contract is ported; absence of that port is never interpreted as
//! permission. Every decision below runs inside the same writer transaction as `execution-started`.

use std::path::{Path, PathBuf};

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Txn, WriteError};
use mentis_record::{Flow, Param};

use crate::artifacts::{Rec, Stop};
use crate::session_work::parked_over;
use crate::turns::authority_in_force;

use super::durable::StartCheck;

const EXPECTATION: &str = "expectation-recorded";
const WITHDRAWN: &str = "expectation-met";
const ROUTED: &str = "agent-request-routed";
const AUTHORITY: [&str; 7] = [
    "open_topic",
    "open_conversation",
    "summon_participant",
    "propose_material",
    "respond",
    "write_source",
    "coordinate",
];

/// A prepared policy fence. `from_start` binds it to the exact causal identity and authority the
/// proposed durable start says it will use; `check` reads those facts again at the writer position.
#[derive(Debug)]
pub struct NativeStartPolicy {
    root: PathBuf,
    start: ActRecord,
    expectation: String,
    conversation: String,
    turn: String,
    authority: Vec<String>,
    admission: Option<Py>,
    managed: bool,
    consent: Option<Py>,
}

/// Record-authoritative closure policy for a held dispatch. It is intentionally narrower than a
/// start policy: managed context is checked when the released dispatch reaches its ordinary start
/// gate. Here the question is only whether owner/record state has already closed the owed work.
#[derive(Clone, Debug)]
pub struct NativeReleasePolicy {
    root: PathBuf,
    expectation: String,
}

impl NativeStartPolicy {
    pub fn from_start(root: impl AsRef<Path>, start: &ActRecord) -> Result<Self, String> {
        let expectation = required(start.caused_by.as_deref(), "start.caused_by request")?;
        let conversation = required(start.conversation.as_deref(), "start.conversation")?;
        let turn = required(start.turn.as_deref(), "start.turn")?;
        let detail = object(start.detail.as_ref(), "execution-started detail")?;
        let authority = object(field(detail, "authority"), "execution-started authority")?;
        let admission = match field(detail, "dispatch_admission") {
            None | Some(Py::None) => None,
            Some(value @ Py::Dict(_)) => Some(value.clone()),
            Some(_) => return Err("execution-started dispatch_admission must be an object".into()),
        };
        let scope = field(authority, "scope").and_then(Py::as_str);
        let mut organising = strings(field(authority, "organising"), "authority.organising")?;
        if organising.iter().any(|operation| {
            !AUTHORITY
                .iter()
                .any(|allowed| *allowed == operation.as_str())
        }) {
            return Err("execution-started authority names an unknown operation".into());
        }
        let authority_len = organising.len();
        organising.sort();
        organising.dedup();
        if organising.len() != authority_len {
            return Err("execution-started authority names an operation twice".into());
        }
        let expected_scope = if organising.is_empty() {
            "worker"
        } else {
            "organising"
        };
        if scope != Some(expected_scope) {
            return Err(format!(
                "execution-started authority scope must be {expected_scope} for its organising operations"
            ));
        }
        Ok(NativeStartPolicy {
            root: root.as_ref().to_path_buf(),
            start: start.clone(),
            expectation: expectation.into(),
            conversation: conversation.into(),
            turn: turn.into(),
            authority: organising,
            admission,
            managed: false,
            consent: None,
        })
    }

    pub fn with_consent(mut self, consent: Py) -> Self {
        self.consent = Some(consent);
        self
    }

    /// Compose this ordinary policy with the managed-context verifier. Only that verifier may opt
    /// in; a routed start using the policy alone continues to fail closed.
    pub(crate) fn managed(mut self) -> Self {
        self.managed = true;
        self
    }

    pub fn check(self) -> StartCheck {
        Box::new(move |tx| self.admit(tx))
    }

    /// Run the fence directly when a caller needs to compose another check into the same start job.
    pub fn admit(self, tx: &mut Txn<'_>) -> Result<(), WriteError> {
        let mut rec = Rec::new(tx, &self.root);
        let request = rec
            .act(Some(&self.expectation))
            .map_err(policy_read)?
            .filter(|act| act.is(EXPECTATION))
            .ok_or_else(|| refused("the native start's caused_by does not name a request"))?;
        if request.conversation.as_deref() != Some(self.conversation.as_str())
            || request.turn.as_deref() != Some(self.turn.as_str())
        {
            return Err(refused(
                "the native start does not name its request's Conversation and Turn",
            ));
        }
        if let Some(expected) = &self.admission {
            super::admission::verify(&mut rec.tx, &self.root, &self.expectation, expected)?;
            // The verifier uses its own record view at this same transaction position.
            rec = Rec::new(tx, &self.root);
        }

        // `message_context.accepted` owns this family. Until its full frozen snapshot and audit
        // append are native, treating a routed request as ordinary would bypass its send fence.
        if !self.managed
            && rec
                .on_turn(&self.turn)
                .map_err(policy_read)?
                .iter()
                .any(|act| act.is(ROUTED))
        {
            return Err(refused(
                "Fluid-routed work needs the native managed-context reservation port",
            ));
        }
        let mut magnet_owned = false;
        rec.tx.query(
            "SELECT 1 FROM operational WHERE conversation = ?1 AND +act = 'own-conversation-claimed' \
             AND json_type(detail, '$.magnet') = 'text' LIMIT 1",
            &[Param::Text(&self.conversation)],
            &mut |_| {
                magnet_owned = true;
                Ok(Flow::Stop)
            },
        )?;
        if magnet_owned && !self.managed {
            return Err(refused(
                "Magnet-owned work needs the native managed-context reservation port",
            ));
        }

        let children = rec.children(&self.expectation).map_err(policy_read)?;
        if children.iter().any(|act| {
            act.is(WITHDRAWN)
                && act
                    .detail_get("withdrawn")
                    .ok()
                    .flatten()
                    .is_some_and(Py::truthy)
        }) {
            return Err(refused("the request was withdrawn before the native start"));
        }
        // A malformed withdrawal must fail closed instead of disappearing through the predicate.
        for act in children.iter().filter(|act| act.is(WITHDRAWN)) {
            let _ = act.detail_get("withdrawn").map_err(policy_read)?;
        }
        if parked_over(&mut rec, &self.expectation)
            .map_err(policy_read)?
            .is_some()
        {
            return Err(refused(
                "the owner stopped this work before the native start",
            ));
        }

        let mut current = authority_in_force(&mut rec, &self.expectation).map_err(policy_read)?;
        current.retain(|operation| AUTHORITY.iter().any(|allowed| *allowed == operation));
        current.sort();
        current.dedup();
        if current != self.authority {
            return Err(refused(
                "the request's authority changed before the native start",
            ));
        }
        if let Some(expected) = self.consent {
            let proposed = mentis_ops::acts::Act::proposed(&self.start);
            let mut scope = crate::artifacts::InTxn { tx: &mut rec.tx, n: 0 };
            let asked = mentis_ops::asked::asked_with(&mut scope, &proposed).map_err(|error| {
                refused(format!(
                    "native start consent could not be projected: {error}"
                ))
            })?;
            if asked.get("consent") != Some(&expected) {
                return Err(refused(
                    "the request's consent changed before the native start",
                ));
            }
        }
        Ok(())
    }
}

impl NativeReleasePolicy {
    pub fn new(root: impl AsRef<Path>, expectation: impl Into<String>) -> Result<Self, String> {
        let expectation = expectation.into();
        if expectation.is_empty() {
            return Err("a release policy needs its held request".into());
        }
        Ok(NativeReleasePolicy {
            root: root.as_ref().to_path_buf(),
            expectation,
        })
    }

    /// Admit a release claim only while no durable owner/record closure stands.
    pub fn claim_check(self) -> StartCheck {
        Box::new(move |tx| match self.status(tx)? {
            None => Ok(()),
            Some(reason) => Err(refused(format!(
                "the held dispatch is no longer releasable: {reason}"
            ))),
        })
    }

    /// Commit `dispatch-hold-ended` only if the named closure still stands in that transaction.
    pub fn end_check(self, expected: &'static str) -> StartCheck {
        Box::new(move |tx| match self.status(tx)? {
            Some(reason) if reason == expected => Ok(()),
            Some(reason) => Err(refused(format!(
                "the held dispatch closure changed from {expected} to {reason}"
            ))),
            None => Err(refused(format!(
                "the held dispatch is no longer closed by {expected}"
            ))),
        })
    }

    pub fn status(self, tx: &mut Txn<'_>) -> Result<Option<&'static str>, WriteError> {
        let mut rec = Rec::new(tx, &self.root);
        if rec
            .act(Some(&self.expectation))
            .map_err(policy_read)?
            .filter(|act| act.is(EXPECTATION))
            .is_none()
        {
            return Ok(Some("unreadable"));
        }
        let children = rec.children(&self.expectation).map_err(policy_read)?;
        for act in children.iter().filter(|act| act.is(WITHDRAWN)) {
            match act.detail_get("withdrawn").map_err(policy_read)? {
                Some(value) if value.truthy() => return Ok(Some("withdrawn")),
                Some(_) | None => {}
            }
        }
        if parked_over(&mut rec, &self.expectation)
            .map_err(policy_read)?
            .is_some()
        {
            return Ok(Some("owner-stopped-work"));
        }
        if children.iter().any(|act| act.is(WITHDRAWN)) {
            return Ok(Some("met"));
        }
        Ok(None)
    }
}

fn policy_read(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => refused(format!(
            "native dispatch could not confirm policy: {detail}"
        )),
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn required<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn object<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a [(String, Py)], String> {
    match value {
        Some(Py::Dict(fields)) => Ok(fields),
        _ => Err(format!("{name} must be an object")),
    }
}

fn field<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn strings(value: Option<&Py>, name: &str) -> Result<Vec<String>, String> {
    match value {
        Some(Py::List(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{name} must contain only operation names"))
            })
            .collect(),
        _ => Err(format!("{name} must be a list")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::pyjson;

    #[test]
    fn policy_is_bound_to_the_authority_recorded_on_the_start() {
        let mut start = ActRecord {
            caused_by: Some("opr-work".into()),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            detail: Some(pyjson::dict([(
                "authority",
                pyjson::dict([
                    ("scope", Py::str("organising")),
                    ("organising", Py::List(vec![Py::str("coordinate")])),
                ]),
            )])),
            ..ActRecord::default()
        };
        let policy = NativeStartPolicy::from_start("brain", &start).unwrap();
        assert_eq!(policy.authority, vec!["coordinate"]);
        if let Some(Py::Dict(detail)) = &mut start.detail
            && let Some((_, Py::Dict(authority))) =
                detail.iter_mut().find(|(key, _)| key == "authority")
            && let Some((_, scope)) = authority.iter_mut().find(|(key, _)| key == "scope")
        {
            *scope = Py::str("worker");
        }
        assert!(
            NativeStartPolicy::from_start("brain", &start)
                .unwrap_err()
                .contains("scope")
        );
    }
}
