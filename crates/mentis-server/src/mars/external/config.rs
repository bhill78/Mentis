//! Parse only explicit operator-supplied bytes. This is not a configuration file reader.
//! The lifecycle owner must verify config ownership/ACLs, keep it outside collected trees,
//! and admit changes only through explicit restart/reconfiguration. Same-principal agents
//! cannot be distinguished with file ACLs. No automatic environment/path discovery.
use super::types::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub format: u32,
    pub enabled: bool,
    pub sources: Vec<Binding>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub source_id: String,
    pub label: String,
    pub adapter: Adapter,
    pub root: PathBuf,
}
/// Only this path-free descriptor is suitable for the receiving installation.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub source_id: String,
    pub label: String,
    pub adapter: Adapter,
}
impl Descriptor {
    pub fn validate(&self) -> Result<(), Error> {
        if safe_id(&self.source_id) && safe_label(&self.label) {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
}
impl Config {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_FILE {
            return Err(Error::Limit);
        }
        let config: Self = serde_json::from_slice(bytes).map_err(|_| Error::Malformed)?;
        if config.format != 1 || config.sources.len() > MAX_SOURCES {
            return Err(Error::Malformed);
        }
        let mut ids = BTreeSet::new();
        for s in &config.sources {
            s.descriptor().validate()?;
            if !ids.insert(&s.source_id) || !super::paths::valid_root(&s.root) {
                return Err(Error::Malformed);
            }
        }
        Ok(config)
    }
    /// Absence and explicit disabled both result in no sources. No fallback discovery.
    pub fn active(config: Option<&Self>) -> &[Binding] {
        config.filter(|c| c.enabled).map_or(&[], |c| &c.sources)
    }
}
impl Binding {
    pub fn descriptor(&self) -> Descriptor {
        Descriptor {
            source_id: self.source_id.clone(),
            label: self.label.clone(),
            adapter: self.adapter,
        }
    }
    /// No Git adapter is enabled until OS confinement is independently implemented/verified.
    pub fn collection_state(&self) -> SourceState {
        SourceState::Unsupported
    }
}
