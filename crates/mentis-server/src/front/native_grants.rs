//! Live grants owned by the native dispatcher.
//!
//! Python's mirror remains a compatibility source while Python dispatch exists. Native runs do
//! not enter that mirror: their opaque token is prepared before MARS opens, activated only after
//! the durable start commits, and revoked when the run stops. A served answer holds the grant
//! through the socket tail, so revocation and the last accepted response byte are ordered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::grants::Grant;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::grants::Identity;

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
