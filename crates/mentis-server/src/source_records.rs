//! Durable Source collection declarations and scope revisions.
//!
//! These are ordinary operational acts. Every read first restricts candidates through
//! `idx_operational_act`; a collection filter is applied only inside that bounded act family.

use mentis_ops::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, Txn, WriteError};
use mentis_record::{Flow, Param, ReadScope, RecordError, Row, Value};
use serde_json::{Map, Value as Json};

pub const DECLARED: &str = "source-collection-declared";
pub const SCOPE_REVISED: &str = "source-scope-revised";

const DECLARATIONS: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-collection-declared' ORDER BY seq";
const DECLARATION: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-collection-declared' AND json_extract(detail, '$.collection') = ?1 \
    ORDER BY seq LIMIT 1";
const REVISIONS: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-scope-revised' AND json_extract(detail, '$.collection') = ?1 ORDER BY seq";

pub const STATEMENTS: [&str; 3] = [DECLARATIONS, DECLARATION, REVISIONS];

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub id: String,
    pub at: f64,
    pub detail: Map<String, Json>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveScope {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub options: Map<String, Json>,
    /// `options` in the order the act stored them (Python's dict order), as Python carries them.
    pub options_py: Py,
    pub act: String,
    pub declaration: String,
    pub revision: Option<String>,
    pub revised_by: Option<String>,
    pub at: f64,
}

fn text(row: &dyn Row, column: usize) -> Result<Option<String>, RecordError> {
    Ok(match row.value(column)? {
        Value::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    })
}

fn number(row: &dyn Row, column: usize) -> Result<Option<f64>, RecordError> {
    Ok(match row.value(column)? {
        Value::Integer(value) => Some(value as f64),
        Value::Real(value) if value.is_finite() => Some(value),
        _ => None,
    })
}

fn row_declaration(row: &dyn Row) -> Result<Option<Declaration>, RecordError> {
    let Some(id) = text(row, 0)? else {
        return Ok(None);
    };
    let Some(at) = number(row, 1)? else {
        return Ok(None);
    };
    let Some(detail) = text(row, 2)?
        .and_then(|value| serde_json::from_str::<Json>(&value).ok())
        .and_then(|value| value.as_object().cloned())
    else {
        return Ok(None);
    };
    if !detail.get("collection").is_some_and(Json::is_string)
        || !detail.get("connector").is_some_and(Json::is_string)
    {
        return Ok(None);
    }
    Ok(Some(Declaration { id, at, detail }))
}

pub fn declarations(scope: &mut dyn ReadScope) -> Result<Vec<Declaration>, RecordError> {
    let mut out = Vec::new();
    scope.query(DECLARATIONS, &[], &mut |row| {
        if let Some(value) = row_declaration(row)? {
            out.push(value);
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

pub fn declaration(
    scope: &mut dyn ReadScope,
    collection: &str,
) -> Result<Option<Declaration>, RecordError> {
    let mut out = None;
    scope.query(DECLARATION, &[Param::Text(collection)], &mut |row| {
        out = row_declaration(row)?;
        Ok(Flow::Stop)
    })?;
    Ok(out)
}

/// The stored detail of a collection's first declaration: `None` for no declaration,
/// `Some(None)` for one whose detail isn't text.
pub(crate) fn first_declaration_detail(
    scope: &mut dyn ReadScope,
    collection: &str,
) -> Result<Option<Option<String>>, RecordError> {
    let mut out = None;
    scope.query(DECLARATION, &[Param::Text(collection)], &mut |row| {
        out = Some(text(row, 2)?);
        Ok(Flow::Stop)
    })?;
    Ok(out)
}

fn strings(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect()
}

fn object(value: Option<&Json>) -> Map<String, Json> {
    value.and_then(Json::as_object).cloned().unwrap_or_default()
}

/// The stored `options` of a detail's `scope` (a revision) or of the detail itself (a
/// declaration), in the order they were written: `{}` where there are none.
fn stored_options(detail: Option<&str>, scoped: bool) -> Py {
    let options = detail.and_then(mentis_ops::pyjson::loads).and_then(|detail| {
        let holder = if scoped { detail.get("scope")?.clone() } else { detail };
        holder.get("options").cloned()
    });
    match options {
        Some(options @ Py::Dict(_)) => options,
        _ => Py::Dict(Vec::new()),
    }
}

/// The latest revision, or the declaration itself, with the act that established the scope.
pub fn effective_scope(
    scope: &mut dyn ReadScope,
    collection: &str,
) -> Result<Option<EffectiveScope>, RecordError> {
    let Some(decl) = declaration(scope, collection)? else {
        return Ok(None);
    };
    let mut latest: Option<(String, f64, Map<String, Json>, String)> = None;
    scope.query(REVISIONS, &[Param::Text(collection)], &mut |row| {
        let Some(id) = text(row, 0)? else {
            return Ok(Flow::Continue);
        };
        let Some(at) = number(row, 1)? else {
            return Ok(Flow::Continue);
        };
        let Some(raw) = text(row, 2)? else {
            return Ok(Flow::Continue);
        };
        let Some(detail) = serde_json::from_str::<Json>(&raw)
            .ok()
            .and_then(|value| value.as_object().cloned())
        else {
            return Ok(Flow::Continue);
        };
        latest = Some((id, at, detail, raw));
        Ok(Flow::Continue)
    })?;
    let answer = if let Some((id, at, detail, raw)) = latest {
        let revised = object(detail.get("scope"));
        EffectiveScope {
            include: strings(revised.get("include")),
            exclude: strings(revised.get("exclude")),
            options: object(revised.get("options")),
            options_py: stored_options(Some(&raw), true),
            act: id.clone(),
            declaration: decl.id,
            revision: Some(id),
            revised_by: detail
                .get("revised_by")
                .and_then(Json::as_str)
                .map(str::to_owned),
            at,
        }
    } else {
        // Only a collection with options needs their stored order read again.
        let options_py = if object(decl.detail.get("options")).is_empty() {
            Py::Dict(Vec::new())
        } else {
            stored_options(first_declaration_detail(scope, collection)?.flatten().as_deref(), false)
        };
        EffectiveScope {
            include: strings(decl.detail.get("include")),
            exclude: strings(decl.detail.get("exclude")),
            options: object(decl.detail.get("options")),
            options_py,
            act: decl.id.clone(),
            declaration: decl.id,
            revision: None,
            revised_by: None,
            at: decl.at,
        }
    };
    Ok(Some(answer))
}

/// The act currently establishing a collection's scope, read under the writer transaction.
pub(crate) fn current_scope_act(
    tx: &mut Txn<'_>,
    collection: &str,
) -> Result<Option<(String, Option<String>)>, WriteError> {
    let mut revision = None;
    tx.query(REVISIONS, &[Param::Text(collection)], &mut |row| {
        if let Some(id) = text(row, 0)? {
            revision = Some(id);
        }
        Ok(Flow::Continue)
    })?;
    if let Some(id) = revision {
        return Ok(Some((id.clone(), Some(id))));
    }
    let mut declaration = None;
    tx.query(DECLARATION, &[Param::Text(collection)], &mut |row| {
        declaration = text(row, 0)?;
        Ok(Flow::Stop)
    })?;
    Ok(declaration.map(|id| (id, None)))
}

/// Python's shared pattern normalization: defaults, slash normalization, trim, no empty pattern.
pub fn patterns(values: Option<&[String]>, defaults: &[&str]) -> Result<Vec<String>, String> {
    values
        .map(|values| values.iter().map(String::as_str).collect())
        .unwrap_or_else(|| defaults.to_vec())
        .into_iter()
        .map(|value| {
            let value = value.replace('\\', "/").trim().to_owned();
            if value.is_empty() {
                Err("an empty filter pattern means nothing; leave it out".into())
            } else {
                Ok(value)
            }
        })
        .collect()
}

/// What every act of one call also says (a hand-started session's annotations), applied to each
/// act this module and the sweep writer append.
pub type Stamp<'a> = &'a dyn Fn(&mut ActRecord) -> Result<(), WriteError>;

/// The stamp of a call that says nothing more of its acts.
pub fn unstamped(_: &mut ActRecord) -> Result<(), WriteError> {
    Ok(())
}

fn json_py(value: &Json) -> Py {
    mentis_ops::pyjson::loads(&value.to_string()).expect("serde JSON is accepted JSON")
}

#[allow(clippy::too_many_arguments)]
pub fn append_declaration(
    tx: &mut Txn<'_>,
    now: f64,
    actor: &str,
    written_by: Option<&str>,
    name: &str,
    connector: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Map<String, Json>>,
) -> Result<(String, String), WriteError> {
    let collection = format!(
        "col-{}",
        crate::mars::links::random_hex(6)
            .map_err(|error| { WriteError::Unsure { detail: error } })?
    );
    append_declaration_as(
        tx,
        now,
        actor,
        written_by,
        &collection,
        name,
        connector,
        include,
        exclude,
        options,
    )
}

/// Append a declaration using an already-generated collection id. New-folder confirmation needs
/// the id before its transaction so its machine-local binding can be removed on any refusal.
#[allow(clippy::too_many_arguments)]
pub fn append_declaration_as(
    tx: &mut Txn<'_>,
    now: f64,
    actor: &str,
    written_by: Option<&str>,
    collection: &str,
    name: &str,
    connector: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Map<String, Json>>,
) -> Result<(String, String), WriteError> {
    append_declaration_stamped(
        tx, now, actor, written_by, collection, name, connector, include, exclude, options,
        &unstamped,
    )
}

/// [`append_declaration_as`] for a call whose acts say more of it.
#[allow(clippy::too_many_arguments)]
pub fn append_declaration_stamped(
    tx: &mut Txn<'_>,
    now: f64,
    actor: &str,
    written_by: Option<&str>,
    collection: &str,
    name: &str,
    connector: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Map<String, Json>>,
    stamp: Stamp<'_>,
) -> Result<(String, String), WriteError> {
    append_declaration_detail(
        tx,
        now,
        actor,
        written_by,
        collection,
        name,
        connector,
        include,
        exclude,
        options.map(|options| json_py(&Json::Object(options.clone()))),
        stamp,
    )
}

/// [`append_declaration_stamped`] with the connector's options as Python's own dict, in the
/// order its `checked_options` made them (a Git scope is `{ref, commits}`).
#[allow(clippy::too_many_arguments)]
pub fn append_declaration_detail(
    tx: &mut Txn<'_>,
    now: f64,
    actor: &str,
    written_by: Option<&str>,
    collection: &str,
    name: &str,
    connector: &str,
    include: &[String],
    exclude: &[String],
    options: Option<Py>,
    stamp: Stamp<'_>,
) -> Result<(String, String), WriteError> {
    let id = format!(
        "opr-{}",
        crate::mars::links::random_hex(6)
            .map_err(|error| { WriteError::Unsure { detail: error } })?
    );
    let mut fields = vec![
        ("collection".into(), Py::str(collection)),
        ("name".into(), Py::str(name)),
        ("connector".into(), Py::str(connector)),
        (
            "include".into(),
            Py::List(include.iter().map(Py::str).collect()),
        ),
        (
            "exclude".into(),
            Py::List(exclude.iter().map(Py::str).collect()),
        ),
    ];
    if let Some(options) = options {
        fields.push(("options".into(), options));
    }
    fields.extend([
        ("declared_by".into(), Py::str(actor)),
        ("declared_at".into(), Py::Float(now)),
        ("written_by".into(), Py::opt_str(written_by)),
    ]);
    let mut record = ActRecord {
        id: id.clone(),
        at: now,
        actor: actor.into(),
        act: DECLARED.into(),
        because: Some("a Bulk Source collection declared".into()),
        about: Some(Py::List(vec![Py::str(collection)])),
        detail: Some(Py::Dict(fields)),
        ..ActRecord::default()
    };
    stamp(&mut record)?;
    tx.append_act(&record)?;
    Ok((collection.into(), id))
}

#[allow(clippy::too_many_arguments)]
pub fn append_revision(
    tx: &mut Txn<'_>,
    now: f64,
    declaration: &Declaration,
    previous: &EffectiveScope,
    actor: &str,
    written_by: Option<&str>,
    include: &[String],
    exclude: &[String],
    options: &Map<String, Json>,
    because: Option<&str>,
) -> Result<String, WriteError> {
    append_revision_stamped(
        tx, now, declaration, previous, actor, written_by, include, exclude, options, because,
        &unstamped,
    )
}

/// [`append_revision`] for a call whose acts say more of it.
#[allow(clippy::too_many_arguments)]
pub fn append_revision_stamped(
    tx: &mut Txn<'_>,
    now: f64,
    declaration: &Declaration,
    previous: &EffectiveScope,
    actor: &str,
    written_by: Option<&str>,
    include: &[String],
    exclude: &[String],
    options: &Map<String, Json>,
    because: Option<&str>,
    stamp: Stamp<'_>,
) -> Result<String, WriteError> {
    append_revision_ordered(
        tx,
        now,
        declaration,
        previous,
        actor,
        written_by,
        include,
        exclude,
        options,
        json_py(&Json::Object(options.clone())),
        because,
        stamp,
    )
}

/// [`append_revision_stamped`] with the new `options` as Python orders them (`options_py`, the
/// same value as `options`); the previous ones are carried as they were stored.
#[allow(clippy::too_many_arguments)]
pub fn append_revision_ordered(
    tx: &mut Txn<'_>,
    now: f64,
    declaration: &Declaration,
    previous: &EffectiveScope,
    actor: &str,
    written_by: Option<&str>,
    include: &[String],
    exclude: &[String],
    options: &Map<String, Json>,
    options_py: Py,
    because: Option<&str>,
    stamp: Stamp<'_>,
) -> Result<String, WriteError> {
    if !revision_changes(previous, include, exclude, options) {
        return Err(WriteError::Refused {
            detail: "that is already this collection's scope; nothing was recorded".into(),
        });
    }
    let id = format!(
        "opr-{}",
        crate::mars::links::random_hex(6)
            .map_err(|error| { WriteError::Unsure { detail: error } })?
    );
    let collection = declaration.detail["collection"]
        .as_str()
        .unwrap_or_default();
    let connector = declaration.detail["connector"].as_str().unwrap_or_default();
    let carry_options = !options.is_empty() || !previous.options.is_empty();
    let mut scope = vec![
        (
            "include".into(),
            Py::List(include.iter().map(Py::str).collect()),
        ),
        (
            "exclude".into(),
            Py::List(exclude.iter().map(Py::str).collect()),
        ),
    ];
    let mut prior = vec![
        (
            "include".into(),
            Py::List(previous.include.iter().map(Py::str).collect()),
        ),
        (
            "exclude".into(),
            Py::List(previous.exclude.iter().map(Py::str).collect()),
        ),
        ("act".into(), Py::str(&previous.act)),
    ];
    if carry_options {
        scope.push(("options".into(), options_py));
        prior.push(("options".into(), previous.options_py.clone()));
    }
    let mut record = ActRecord {
        id: id.clone(),
        at: now,
        actor: actor.into(),
        act: SCOPE_REVISED.into(),
        because: Some(because.unwrap_or("a Bulk Source scope revised").into()),
        about: Some(Py::List(vec![Py::str(collection)])),
        detail: Some(dict([
            ("collection", Py::str(collection)),
            ("connector", Py::str(connector)),
            ("scope", Py::Dict(scope)),
            ("revised_by", Py::str(actor)),
            ("because", Py::opt_str(because)),
            ("written_by", Py::opt_str(written_by)),
            ("previous", Py::Dict(prior)),
        ])),
        ..ActRecord::default()
    };
    stamp(&mut record)?;
    tx.append_act(&record)?;
    Ok(id)
}

pub fn revision_changes(
    previous: &EffectiveScope,
    include: &[String],
    exclude: &[String],
    options: &Map<String, Json>,
) -> bool {
    previous.include != include || previous.exclude != exclude || &previous.options != options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_the_shared_source_rule() {
        assert_eq!(patterns(None, &["*"]).unwrap(), ["*"]);
        assert_eq!(
            patterns(Some(&[" docs\\*.md ".into(), "x".into()]), &[]).unwrap(),
            ["docs/*.md", "x"]
        );
        assert_eq!(
            patterns(Some(&["  ".into()]), &[]).unwrap_err(),
            "an empty filter pattern means nothing; leave it out"
        );
    }

    #[test]
    fn revision_equality_includes_connector_options() {
        let mut options = Map::new();
        options.insert("ref".into(), Json::String("main".into()));
        let scope = EffectiveScope {
            include: vec!["*".into()],
            exclude: vec![],
            options: options.clone(),
            options_py: Py::Dict(Vec::new()),
            act: "opr-a".into(),
            declaration: "opr-a".into(),
            revision: None,
            revised_by: None,
            at: 1.0,
        };
        assert!(!revision_changes(&scope, &["*".into()], &[], &options));
        options.insert("commits".into(), Json::from(10));
        assert!(revision_changes(&scope, &["*".into()], &[], &options));
    }
}
