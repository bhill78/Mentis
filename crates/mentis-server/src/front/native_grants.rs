//! Live grants owned by the native dispatcher.
//!
//! Python's mirror remains a compatibility source while Python dispatch exists. Native runs do
//! not enter that mirror: their opaque token is prepared before MARS opens, activated only after
//! the durable start commits, and revoked when the run stops. A served answer holds the grant
//! through the socket tail, so revocation and the last accepted response byte are ordered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::Py;
use mentis_record::write::ActRecord;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::grants::{Grant, Identity};
use super::tail::{Barrier, Refused};

#[derive(Default)]
struct State {
    by_key: HashMap<String, Arc<Entry>>,
    by_execution: HashMap<String, String>,
}

struct Entry {
    grant: Grant,
    live: Mutex<Live>,
}

#[derive(Default)]
struct Live {
    active: bool,
    holds: usize,
}

/// The front-local grant table. It is deliberately not durable: its lifetime is the native run.
#[derive(Clone, Default)]
pub struct NativeGrants {
    state: Arc<Mutex<State>>,
}

/// The only scope choices native production composition may make. Ordinary scope is read from the
/// start's record-authoritative authority. Managed scope is a mechanical function of the verified
/// Magnet id and whether its selector carries a Perspective.
pub enum Scope<'a> {
    Recorded,
    Magnet { id: &'a str, synthesis: bool },
}

/// Build the exact door grant from a complete decided start. No caller supplies identity,
/// operations, or a free-form scope.
pub fn from_start(
    corpus: &str,
    start: &ActRecord,
    scope: Scope<'_>,
    delivered: Vec<String>,
) -> Result<Grant, String> {
    if corpus.is_empty() || start.act != "execution-started" || start.id.is_empty() {
        return Err("a native grant needs its corpus and named execution-started".into());
    }
    let detail = object(start.detail.as_ref(), "execution-started detail")?;
    let authority = object(field(detail, "authority"), "execution-started authority")?;
    let recorded_scope = text(field(authority, "scope"), "authority.scope")?;
    let operations = strings(field(authority, "organising"), "authority.organising")?;
    if operations.iter().any(String::is_empty) || has_duplicates(&operations) {
        return Err("execution-started authority has invalid organising operations".into());
    }
    let scope = match scope {
        Scope::Recorded => recorded_scope.to_owned(),
        Scope::Magnet { id, synthesis } => {
            if id.is_empty() || id.chars().any(char::is_whitespace) {
                return Err("a managed native grant needs its Magnet id".into());
            }
            format!(
                "{}{}",
                if synthesis {
                    "magnet-synthesis:"
                } else {
                    "magnet:"
                },
                id
            )
        }
    };
    if delivered.iter().any(String::is_empty) || has_duplicates(&delivered) {
        return Err("a native grant's delivered ids must be non-empty and unique".into());
    }
    Ok(Grant {
        corpus: corpus.to_owned(),
        scope,
        operations: Some(operations),
        identity: Some(Identity {
            instance: Some(required(start.execution.as_deref(), "execution")?.into()),
            participant: Some(required(Some(&start.actor), "participant")?.into()),
            runtime: Some(required(start.runtime.as_deref(), "runtime")?.into()),
            expectation: Some(required(start.caused_by.as_deref(), "expectation")?.into()),
            conversation: Some(required(start.conversation.as_deref(), "Conversation")?.into()),
            run: Some(start.id.clone()),
            host: None,
        }),
        delivered: Some(delivered),
    })
}

/// An opaque token reserved for one execution but not yet accepted by the worker door.
#[derive(Clone)]
pub struct Prepared {
    inner: Arc<PreparedInner>,
}

struct PreparedInner {
    table: NativeGrants,
    key: String,
    execution: String,
    token: String,
}

/// A currently active grant retained through one worker request.
pub struct Granted {
    pub grant: Grant,
    entry: Arc<Entry>,
}

/// The tail hold. Revocation marks the entry inactive before a new hold can be obtained; a hold
/// already obtained lives until the whole response is accepted or the connection is aborted.
pub struct Hold {
    entry: Arc<Entry>,
}

impl NativeGrants {
    /// Reserve an OS-random token. The token cannot authorize anything until [`Prepared::activate`].
    pub fn prepare(&self, grant: Grant) -> Result<Prepared, String> {
        let execution = grant
            .identity
            .as_ref()
            .and_then(|identity| identity.instance.as_deref())
            .filter(|execution| !execution.is_empty())
            .ok_or("a native grant needs its execution identity")?
            .to_owned();
        if grant.corpus.is_empty() || grant.scope.is_empty() {
            return Err("a native grant needs its corpus and scope".into());
        }
        let token = crate::session_grant::token()
            .map_err(|error| format!("could not mint a native run grant: {error}"))?;
        let key = key_of(&token);
        let entry = Arc::new(Entry {
            grant,
            live: Mutex::new(Live::default()),
        });
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.by_execution.contains_key(&execution) {
            return Err(format!("execution {execution} already has a native grant"));
        }
        if state.by_key.insert(key.clone(), entry).is_some() {
            return Err("the OS repeated an opaque native grant token".into());
        }
        state.by_execution.insert(execution.clone(), key.clone());
        Ok(Prepared {
            inner: Arc::new(PreparedInner {
                table: self.clone(),
                key,
                execution,
                token,
            }),
        })
    }

    /// Look up only an active grant. The presented token itself is never retained as a table key.
    pub fn serve(&self, key: &str) -> Option<Granted> {
        let entry = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(key)
            .cloned()?;
        let live = entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !live.active {
            return None;
        }
        drop(live);
        Some(Granted {
            grant: entry.grant.clone(),
            entry,
        })
    }

    fn remove(&self, key: &str, execution: &str) {
        let entry = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = state.by_key.remove(key);
            if state
                .by_execution
                .get(execution)
                .is_some_and(|held| held == key)
            {
                state.by_execution.remove(execution);
            }
            entry
        };
        if let Some(entry) = entry {
            entry
                .live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active = false;
        }
    }
}

impl Prepared {
    pub fn token(&self) -> &str {
        &self.inner.token
    }

    pub fn key(&self) -> &str {
        &self.inner.key
    }

    /// The one Rust MCP bridge this run gives MARS. The opaque token appears only in the child
    /// process argument; the execution key carries only its digest, as Python's `run_identity`.
    pub fn mcp_server(
        &self,
        bridge: &str,
        record: &str,
        via: &str,
        project: Option<&str>,
    ) -> Result<Value, String> {
        if bridge.is_empty() || record.is_empty() || via.is_empty() {
            return Err("a native MCP bridge needs its executable, record and server".into());
        }
        let entry = self
            .inner
            .table
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(&self.inner.key)
            .cloned()
            .ok_or("the prepared native grant was retired")?;
        let mut args = vec![
            "--record".to_owned(),
            record.to_owned(),
            "--via".to_owned(),
            via.to_owned(),
            "--capability".to_owned(),
            self.inner.token.clone(),
        ];
        let permits = mentis_ops::rules::permitted::permitted(
            Some(&entry.grant.scope),
            entry.grant.operations.as_deref(),
        );
        if !permits.is_empty() {
            args.extend(["--permits".into(), permits.join(",")]);
        }
        if let Some(project) = project.filter(|project| !project.is_empty()) {
            args.extend(["--project".into(), project.into()]);
        }
        args.extend([
            "--execution".into(),
            format!("{}:{}", self.inner.execution, &self.inner.key[..16]),
        ]);
        Ok(json!({"name": "mentis", "command": bridge, "args": args, "env": []}))
    }

    /// Make this exact prepared grant current. A second activation is refused.
    pub fn activate(&self) -> Result<(), String> {
        let entry = self
            .inner
            .table
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(&self.inner.key)
            .cloned()
            .ok_or("the prepared native grant was retired")?;
        let mut live = entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if live.active {
            return Err("the prepared native grant is already active".into());
        }
        live.active = true;
        Ok(())
    }

    /// Retire the grant. Existing tail holds remain valid; no later request can acquire one.
    pub fn revoke(&self) {
        self.inner
            .table
            .remove(&self.inner.key, &self.inner.execution);
    }
}

impl Drop for PreparedInner {
    fn drop(&mut self) {
        self.table.remove(&self.key, &self.execution);
    }
}

impl Barrier for Granted {
    type Hold = Hold;

    fn check(&self) -> Result<Hold, Refused> {
        let mut live = self
            .entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !live.active {
            return Err(Refused::Forward("native grant retired"));
        }
        live.holds += 1;
        Ok(Hold {
            entry: Arc::clone(&self.entry),
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut live = self
            .entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.holds = live.holds.saturating_sub(1);
    }
}

fn key_of(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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

fn text<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a str, String> {
    match value {
        Some(Py::Str(value)) if !value.is_empty() => Ok(value),
        _ => Err(format!("{name} must be non-empty text")),
    }
}

fn strings(value: Option<&Py>, name: &str) -> Result<Vec<String>, String> {
    match value {
        Some(Py::List(values)) => values
            .iter()
            .map(|value| match value {
                Py::Str(value) => Ok(value.clone()),
                _ => Err(format!("{name} must contain only text")),
            })
            .collect(),
        _ => Err(format!("{name} must be a list")),
    }
}

fn has_duplicates(values: &[String]) -> bool {
    let mut seen = std::collections::HashSet::new();
    values.iter().any(|value| !seen.insert(value))
}

fn required<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("a native grant needs its {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(execution: &str) -> Grant {
        Grant {
            corpus: "brain".into(),
            scope: "worker".into(),
            operations: Some(vec!["respond".into()]),
            identity: Some(Identity {
                instance: Some(execution.into()),
                participant: Some("ent-participant".into()),
                runtime: Some("codex".into()),
                expectation: Some("opr-request".into()),
                conversation: Some("ent-conversation".into()),
                run: Some("opr-run".into()),
                host: None,
            }),
            delivered: Some(vec!["ent-governance".into()]),
        }
    }

    fn start() -> ActRecord {
        ActRecord {
            id: "opr-run".into(),
            actor: "ent-participant".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            execution: Some("execution-a".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-request".into()),
            detail: Some(Py::Dict(vec![(
                "authority".into(),
                Py::Dict(vec![
                    ("scope".into(), Py::str("organising")),
                    ("organising".into(), Py::List(vec![Py::str("respond")])),
                ]),
            )])),
            ..ActRecord::default()
        }
    }

    #[test]
    fn grant_identity_and_operations_come_only_from_the_decided_start() {
        let ordinary = from_start(
            "brain",
            &start(),
            Scope::Recorded,
            vec!["ent-governance".into()],
        )
        .unwrap();
        let mut expected = grant("execution-a");
        expected.scope = "organising".into();
        assert_eq!(ordinary, expected);
        let managed = from_start(
            "brain",
            &start(),
            Scope::Magnet {
                id: "mag-123",
                synthesis: true,
            },
            Vec::new(),
        )
        .unwrap();
        assert_eq!(managed.scope, "magnet-synthesis:mag-123");
        assert_eq!(managed.operations, Some(vec!["respond".into()]));

        let mut malformed = start();
        malformed.execution = None;
        assert!(from_start("brain", &malformed, Scope::Recorded, Vec::new()).is_err());
        assert!(
            from_start(
                "brain",
                &start(),
                Scope::Magnet {
                    id: "bad id",
                    synthesis: false,
                },
                Vec::new()
            )
            .is_err()
        );
    }

    #[test]
    fn prepared_grant_is_the_native_bridge_capability_and_only_its_digest_is_identity() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let server = prepared
            .mcp_server(
                "/release/bin/mentis-mcp",
                "C:/Brain",
                "http://127.0.0.1:8760",
                Some("C:/Work"),
            )
            .unwrap();
        let args = server.get("args").and_then(Value::as_array).unwrap();
        assert_eq!(server.get("name").and_then(Value::as_str), Some("mentis"));
        assert_eq!(args[5].as_str(), Some(prepared.token()));
        assert!(
            args[7]
                .as_str()
                .unwrap()
                .split(',')
                .any(|op| op == "orient")
        );
        let identity = format!("execution-a:{}", &prepared.key()[..16]);
        assert_eq!(args[11].as_str(), Some(identity.as_str()));
        assert!(!server.to_string().contains(&prepared.key()[16..]));
    }

    #[test]
    fn prepared_is_inert_active_is_served_and_drop_retires() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let key = prepared.key().to_owned();
        assert!(table.serve(prepared.key()).is_none());
        prepared.activate().unwrap();
        let served = table.serve(prepared.key()).unwrap();
        assert_eq!(served.grant, grant("execution-a"));
        drop(prepared);
        assert!(table.serve(&key).is_none());
        assert!(matches!(
            served.check(),
            Err(Refused::Forward("native grant retired"))
        ));
    }

    #[test]
    fn one_execution_has_one_live_or_prepared_grant() {
        let table = NativeGrants::default();
        let first = table.prepare(grant("execution-a")).unwrap();
        assert!(matches!(
            table.prepare(grant("execution-a")),
            Err(error) if error.contains("already")
        ));
        drop(first);
        assert!(table.prepare(grant("execution-a")).is_ok());
    }

    #[test]
    fn a_tail_hold_survives_retirement_but_no_new_hold_starts() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let key = prepared.key().to_owned();
        prepared.activate().unwrap();
        let served = table.serve(&key).unwrap();
        let hold = served.check().unwrap();
        prepared.revoke();
        assert!(table.serve(&key).is_none());
        assert!(served.check().is_err());
        drop(hold);
    }
}
