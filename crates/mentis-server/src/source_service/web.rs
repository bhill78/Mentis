//! Public-web collections (`web`, `rss-atom`, `web-search`): previews, confirmations and scope
//! revisions over the optional `source-web-check` and `source-web-survey` capabilities
//! (`webpages.py`, `feeds.py`, `lifecycle.py`).
//!
//! The host checks options and acquires; it receives no Brain, binding, declaration, plan or
//! write decision. Rust compares with the record, keeps the private plan and writes. Each write is
//! in two halves, so a caller can put the second inside its own writer job (an operation key's):
//! a confirmation, made outside the writer, and a commit, which asks again inside the transaction
//! what the confirmation relied on. Nothing is fetched or published inside the writer.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{ReadClass, RecordReader};
use serde_json::{Map, Value as Json};

use super::{PUBLIC_WEB_BINDING, sweep_result, web_connector, web_resolver};
use crate::source_acquisition::{Basis, Plan, Plans};
use crate::source_records::{self, Declaration, EffectiveScope, Stamp};
use crate::source_sweep::{self, Applied};
use crate::{source_capability, source_filesystem};

/// `lifecycle.sweep`'s act.
pub const SWEEP_BECAUSE: &str = "a confirmed Bulk Source sweep";

/// How a public-web step ended without doing what was asked. Nothing was recorded.
#[derive(Clone, Debug, PartialEq)]
pub enum Web {
    /// The request, the record or the Source itself refuses it.
    Refused(String),
    /// The optional capability isn't there. Never a failure of the core.
    Unavailable(String),
}

impl Web {
    /// The refusal as one sentence.
    pub fn words(self, connector: &str) -> String {
        match self {
            Web::Refused(why) => why,
            Web::Unavailable(why) => {
                format!("the optional {connector} capability is unavailable: {why}")
            }
        }
    }
}

impl From<String> for Web {
    fn from(why: String) -> Self {
        Web::Refused(why)
    }
}

fn refused(why: impl Into<String>) -> Web {
    Web::Refused(why.into())
}

/// A scope the connector itself took.
#[derive(Clone, Debug, PartialEq)]
pub struct WebScope {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub options: Map<String, Json>,
}

impl WebScope {
    /// `_scope_view(scope)`, which is also what the survey is asked.
    pub fn view(&self) -> Json {
        serde_json::json!({
            "include": self.include, "exclude": self.exclude, "options": self.options
        })
    }
}

impl From<&EffectiveScope> for WebScope {
    fn from(scope: &EffectiveScope) -> Self {
        Self {
            include: scope.include.clone(),
            exclude: scope.exclude.clone(),
            options: scope.options.clone(),
        }
    }
}

/// The latest observation of each object of a Source.
type Prior = std::collections::BTreeMap<String, source_sweep::Prior>;

/// A public-web collection as the record holds it now.
#[derive(Clone, Debug)]
pub struct WebCollection {
    pub declaration: Declaration,
    pub connector: String,
    pub effective: EffectiveScope,
}

/// The declared public-web collection `collection`.
pub fn web_collection(record: &dyn RecordReader, collection: &str) -> Result<WebCollection, Web> {
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    let connector = declaration
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .filter(|value| web_connector(value))
        .ok_or_else(|| refused("this step handles public-web collections only"))?
        .to_owned();
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    Ok(WebCollection {
        declaration,
        connector,
        effective,
    })
}

/// A Source's latest observations, and whether and under which binding it was last swept.
struct Standing {
    prior: Prior,
    last: Option<String>,
    swept: bool,
}

fn standing(record: &dyn RecordReader, source: &str, collection: &str) -> Result<Standing, Web> {
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let prior = source_sweep::latest(&mut *read, source).map_err(|error| error.to_string())?;
    let (last, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    Ok(Standing { prior, last, swept })
}

fn binding_changed(last: Option<&str>, swept: bool, prior_empty: bool) -> bool {
    if swept {
        last != Some(PUBLIC_WEB_BINDING)
    } else {
        !prior_empty
    }
}

/// `scope`'s options checked by the connector over `base`, with its patterns over `defaults`.
/// The refusals come in Python's order: the registry's field check, the patterns, the connector.
fn checked_scope(
    connector: &str,
    include: Option<&[String]>,
    exclude: Option<&[String]>,
    defaults: (&[&str], &[&str]),
    options: &Json,
    base: Option<&Map<String, Json>>,
) -> Result<WebScope, Web> {
    let base = base.map(|base| Json::Object(base.clone()));
    let checked = match source_capability::check(connector, options, base.as_ref()) {
        source_capability::Checked::RefusedFields(why) => return Err(Web::Refused(why)),
        source_capability::Checked::Unavailable(why) => return Err(Web::Unavailable(why)),
        source_capability::Checked::Refused(why) => Err(Web::Refused(why)),
        source_capability::Checked::Options(options) => Ok(options),
    };
    let include = source_records::patterns(include, defaults.0)?;
    let exclude = source_records::patterns(exclude, defaults.1)?;
    Ok(WebScope {
        include,
        exclude,
        options: checked?,
    })
}

/// A proposed scope's list: absent or `null` keeps what is in force.
fn proposed_list(scope: &Map<String, Json>, key: &str) -> Result<Option<Vec<String>>, Web> {
    match scope.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Array(values)) => values
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or_else(|| refused(format!("scope.{key} must be a list of text patterns"))),
        Some(_) => Err(refused(format!(
            "scope.{key} must be a list of text patterns"
        ))),
    }
}

/// `_proposed(eff, scope)`: the scope a plan or a sweep proposes over the one in force.
pub fn propose_web(of: &WebCollection, scope: &Map<String, Json>) -> Result<WebScope, Web> {
    if scope
        .keys()
        .any(|key| !matches!(key.as_str(), "include" | "exclude" | "options"))
    {
        return Err(refused("scope takes only include, exclude and options"));
    }
    let include = proposed_list(scope, "include")?;
    let exclude = proposed_list(scope, "exclude")?;
    let force = &of.effective;
    let defaults = (
        force.include.iter().map(String::as_str).collect::<Vec<_>>(),
        force.exclude.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let under = checked_scope(
        &of.connector,
        include.as_deref(),
        exclude.as_deref(),
        (&defaults.0, &defaults.1),
        scope.get("options").unwrap_or(&Json::Null),
        Some(&force.options),
    )?;
    if under == WebScope::from(force) {
        return Err(refused("that is already this collection's scope"));
    }
    Ok(under)
}

/// The survey of one scope, asked of the optional host.
fn survey(
    connector: &str,
    scope: &WebScope,
) -> Result<(source_filesystem::Survey, Json, Json), Web> {
    match source_capability::survey(connector, &scope.view()) {
        source_capability::Outcome::Survey {
            survey,
            at,
            metadata: _,
            requirements,
        } => Ok((survey, at, requirements)),
        source_capability::Outcome::Refused(why) => Err(Web::Refused(why)),
        source_capability::Outcome::Unavailable(why) => Err(Web::Unavailable(why)),
    }
}

/// `_preview(...)` of a web survey: a page or a feed has no sensitive files or categories, and the
/// bytes new to the store are those of the admitted digests nothing holds yet.
fn preview(brain: &Path, plan: &Plan, binding_changed: bool) -> Map<String, Json> {
    let mut answer = plan
        .preview(binding_changed)
        .as_object()
        .cloned()
        .unwrap_or_default();
    for field in [
        "sensitive_files",
        "sensitive_decisions",
        "can_confirm",
        "categories",
        "category_decisions",
        "category_note",
        "not_selected",
    ] {
        answer.remove(field);
    }
    let mut new = std::collections::BTreeMap::new();
    for item in &plan.diff.admit {
        if let Some(digest) = item.observation.get("digest").and_then(Json::as_str) {
            let size = item
                .observation
                .get("size")
                .and_then(Json::as_u64)
                .unwrap_or(0);
            if !source_sweep::blob(brain, digest).is_some_and(|path| path.is_file()) {
                new.insert(digest.to_owned(), size);
            }
        }
    }
    answer.insert(
        "bytes_new_to_store".into(),
        Json::from(new.values().sum::<u64>()),
    );
    answer.insert(
        "at".into(),
        plan.basis
            .scope
            .get("capability_at")
            .cloned()
            .unwrap_or(Json::Null),
    );
    answer
}

fn remember(
    plans: &Mutex<Plans>,
    now: f64,
    basis: Basis,
    survey: source_filesystem::Survey,
    prior: &Prior,
) -> Result<Arc<Plan>, Web> {
    plans
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remember(now, basis, Json::Object(Map::new()), survey, prior)
        .map_err(Web::Refused)
}

/// Preview an existing public-web collection under the scope in force, or under a `proposed` one
/// the sweep that confirms it records. The host acquires only; Rust owns prior comparison,
/// private plan retention and every later write.
#[allow(clippy::too_many_arguments)]
pub fn plan_existing_web(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    proposed: Option<&Map<String, Json>>,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, Web> {
    let progress = progress.unwrap_or(&source_filesystem::NoProgress);
    progress.check()?;
    let of = web_collection(record, collection)?;
    let effective = &of.effective;
    let source = format!("{}:{collection}", of.connector);
    let Standing { prior, last, swept } = standing(record, &source, collection)?;
    let revising = proposed.is_some();
    let under = match proposed {
        Some(scope) => propose_web(&of, scope)?,
        None => WebScope::from(effective),
    };
    let (survey, at, requirements) = survey(&of.connector, &under)?;
    progress.check()?;
    let mut basis_scope = serde_json::json!({
        "include": under.include, "exclude": under.exclude,
        "options": under.options, "act": effective.act,
        "declaration": effective.declaration, "revision": effective.revision,
        "capability_at": at, "capability_requirements": requirements
    });
    if revising {
        basis_scope["proposed"] = under.view();
    }
    let basis = Basis {
        corpus: record.corpus_id().into(),
        source,
        collection: collection.into(),
        declaration: effective.declaration.clone(),
        binding: PUBLIC_WEB_BINDING.into(),
        scope_act: effective.act.clone(),
        scope: basis_scope,
    };
    let changed = binding_changed(last.as_deref(), swept, prior.is_empty());
    let plan = remember(plans, now, basis, survey, &prior)?;
    let mut answer = preview(brain, &plan, changed);
    answer.insert("collection".into(), Json::String(collection.into()));
    answer.insert(
        "name".into(),
        of.declaration
            .detail
            .get("name")
            .cloned()
            .unwrap_or(Json::Null),
    );
    let mut scope = under.view();
    scope["act"] = Json::String(effective.act.clone());
    scope["revision"] = if revising {
        Json::String("proposed".into())
    } else {
        effective.revision.clone().map_or(Json::Null, Json::String)
    };
    answer.insert("scope".into(), scope);
    let mut confirm = serde_json::json!({
        "plan": plan.id, "acknowledge_binding_change": changed
    });
    if revising {
        confirm["scope"] = under.view();
        let mut from = WebScope::from(effective).view();
        from["act"] = Json::String(effective.act.clone());
        answer.insert(
            "revising".into(),
            serde_json::json!({"from": from, "to": under.view()}),
        );
    }
    answer.insert("confirm".into(), confirm);
    if changed {
        answer.insert(
            "binding_note".into(),
            Json::String(format!(
                "this collection's binding is new or changed since its last sweep. A binding certifies nothing about the {}: check these differences against what was recorded before confirming, and confirm with acknowledge_binding_change.",
                noun(&of.connector)
            )),
        );
    }
    Ok(Json::Object(answer))
}

/// The connector's `NOUN`.
fn noun(connector: &str) -> &'static str {
    match connector {
        "web" => "page",
        "rss-atom" => "feed",
        _ => "search",
    }
}

/// Preview a new public-web collection. Nothing is declared: the checked scope and the acquired
/// bytes are kept privately in this process until the draft is confirmed.
#[allow(clippy::too_many_arguments)]
pub fn preview_new_web(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    connector: &str,
    name: &str,
    include: Option<&[String]>,
    exclude: Option<&[String]>,
    options: &Json,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, Web> {
    let progress = progress.unwrap_or(&source_filesystem::NoProgress);
    progress.check()?;
    let name = name.trim_matches(crate::leases::is_py_space);
    if name.is_empty() {
        return Err(refused("a collection needs a name"));
    }
    if !web_connector(connector) {
        return Err(refused("this step handles public-web collections only"));
    }
    let under = checked_scope(connector, include, exclude, (&["*"], &[]), options, None)?;
    let draft = format!(
        "draft-{}",
        crate::mars::links::random_hex(6).map_err(Web::Refused)?
    );
    let (survey, at, requirements) = survey(connector, &under)?;
    progress.check()?;
    let basis = Basis {
        corpus: record.corpus_id().into(),
        source: format!("{connector}:{draft}"),
        collection: draft.clone(),
        declaration: draft.clone(),
        binding: PUBLIC_WEB_BINDING.into(),
        scope_act: draft.clone(),
        scope: serde_json::json!({
            "draft": true, "connector": connector, "name": name,
            "include": under.include, "exclude": under.exclude, "options": under.options,
            "act": null, "revision": null,
            "capability_at": at, "capability_requirements": requirements
        }),
    };
    let plan = remember(plans, now, basis, survey, &Default::default())?;
    let mut answer = preview(brain, &plan, false);
    answer.insert("draft".into(), Json::String(draft.clone()));
    answer.insert("collection".into(), Json::Null);
    answer.insert("name".into(), Json::String(name.into()));
    let mut scope = under.view();
    scope["act"] = Json::Null;
    scope["revision"] = Json::Null;
    answer.insert("scope".into(), scope);
    answer.insert(
        "confirm".into(),
        serde_json::json!({
            "draft": draft, "plan": plan.id, "acknowledge_binding_change": false
        }),
    );
    Ok(Json::Object(answer))
}

/// `_sweep_detail(...)` of a web sweep.
fn sweep_detail(
    plan: &Plan,
    connector: &str,
    declaration: &str,
    changed: bool,
    previous: Option<&str>,
) -> Map<String, Json> {
    let mut detail = Map::new();
    detail.insert("plan".into(), Json::String(plan.id.clone()));
    detail.insert("binding".into(), Json::String(PUBLIC_WEB_BINDING.into()));
    detail.insert("binding_changed".into(), Json::Bool(changed));
    detail.insert(
        "previous_binding".into(),
        previous.map_or(Json::Null, |value| Json::String(value.into())),
    );
    detail.insert("declaration".into(), Json::String(declaration.into()));
    detail.insert(
        "resolver".into(),
        Json::String(web_resolver(connector).into()),
    );
    detail.insert(
        "at".into(),
        plan.basis
            .scope
            .get("capability_at")
            .cloned()
            .unwrap_or(Json::Null),
    );
    detail.insert(
        "not_acquired".into(),
        Json::Array(
            plan.survey
                .withheld
                .iter()
                .map(|(path, reason)| serde_json::json!({"path": path, "reason": reason}))
                .collect(),
        ),
    );
    detail.insert("refused".into(), Json::Array(plan.survey.refused.clone()));
    detail.insert(
        "unexamined".into(),
        Json::Array(plan.survey.unexamined.clone()),
    );
    detail.insert(
        "visible_not_selected".into(),
        Json::from(plan.survey.visible.len()),
    );
    detail
}

/// A sweep confirmed against the record as it stood, with the plan's private bytes pinned.
#[derive(Clone, Debug)]
pub struct WebSweep {
    pub plan: Arc<Plan>,
    pub of: WebCollection,
    /// The scope this sweep records first, when its plan proposed one.
    pub revising: Option<WebScope>,
    changed: bool,
    previous: Option<String>,
}

/// Check every fact a sweep's confirmation relies on. Nothing is fetched: a proposed scope is
/// checked by the host and must be the one previewed.
#[allow(clippy::too_many_arguments)]
pub fn confirm_web_sweep(
    record: &dyn RecordReader,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    plan_id: &str,
    proposed: Option<&Map<String, Json>>,
    acknowledge_binding_change: bool,
) -> Result<WebSweep, Web> {
    let corpus = record.corpus_id();
    let of = web_collection(record, collection)?;
    let revising = proposed.map(|scope| propose_web(&of, scope)).transpose()?;
    let source = format!("{}:{collection}", of.connector);
    let Standing { prior, last, swept } = standing(record, &source, collection)?;
    let plan = {
        let mut plans = plans.lock().unwrap_or_else(PoisonError::into_inner);
        let candidate = plans.candidate(now, corpus, plan_id)?;
        if candidate.basis.source != source
            || candidate.basis.collection != collection
            || candidate.basis.declaration != of.effective.declaration
            || candidate.basis.binding != PUBLIC_WEB_BINDING
            || candidate.basis.scope_act != of.effective.act
        {
            return Err(refused(
                "the binding, declaration or scope changed since the preview; Plan again.",
            ));
        }
        if candidate.basis.scope.get("proposed") != revising.as_ref().map(WebScope::view).as_ref() {
            return Err(refused(format!(
                "{plan_id} is not what would be recorded now: the scope given is not the one it \
                 was previewed under. Plan again."
            )));
        }
        plans.checked(
            now,
            corpus,
            plan_id,
            &candidate.basis,
            &Json::Object(Map::new()),
            &prior,
        )?
    };
    let changed = binding_changed(last.as_deref(), swept, prior.is_empty());
    if changed && !acknowledge_binding_change {
        return Err(refused(
            "this is the first sweep under a new or changed binding. Nothing is recorded until the previewed differences are confirmed with acknowledge_binding_change.",
        ));
    }
    Ok(WebSweep {
        plan,
        of,
        revising,
        changed,
        previous: last,
    })
}

/// Who a commit's acts are by, when, and what else they say.
#[derive(Clone, Copy)]
pub struct Writing<'a> {
    pub brain: &'a Path,
    pub now: f64,
    pub actor: &'a str,
    pub written_by: Option<&'a str>,
    pub stamp: Stamp<'a>,
}

/// Record a confirmed sweep inside the caller's transaction, whose bytes it has already retained:
/// the proposed scope's revision, if any, then the sweep. The scope and the Source are asked again
/// here, so a change made since the confirmation refuses it.
pub fn commit_web_sweep(
    tx: &mut Txn<'_>,
    sweep: &WebSweep,
    writing: Writing<'_>,
    because: &str,
    revision_because: Option<&str>,
) -> Result<Applied, WriteError> {
    let plan = &sweep.plan;
    let collection = plan.basis.collection.as_str();
    let current = source_records::current_scope_act(tx, collection)?;
    if current.as_ref().map(|(act, _)| act.as_str()) != Some(plan.basis.scope_act.as_str()) {
        return Err(WriteError::Refused {
            detail: "this collection's scope was revised since the preview; Plan again.".into(),
        });
    }
    let prior = source_sweep::latest_in_txn(tx, &plan.basis.source)?;
    if !plan.matches_prior(&prior) {
        return Err(WriteError::Refused {
            detail: "the Source record changed since the preview; Plan again.".into(),
        });
    }
    let mut revision = current.and_then(|(_, revision)| revision);
    if let Some(under) = &sweep.revising {
        revision = Some(source_records::append_revision_stamped(
            tx,
            writing.now,
            &sweep.of.declaration,
            &sweep.of.effective,
            writing.actor,
            writing.written_by,
            &under.include,
            &under.exclude,
            &under.options,
            revision_because,
            writing.stamp,
        )?);
    }
    let withheld = plan.survey.withheld.keys().cloned().collect();
    source_sweep::apply_stamped(
        tx,
        writing.brain,
        writing.now,
        &plan.basis.source,
        collection,
        &sweep.of.connector,
        &plan.survey.observations,
        |object| plan.survey.examined(object),
        &withheld,
        &serde_json::json!({
            "declaration": plan.basis.declaration, "revision": revision, "within": null
        }),
        sweep_detail(
            plan,
            &sweep.of.connector,
            &plan.basis.declaration,
            sweep.changed,
            sweep.previous.as_deref(),
        ),
        writing.actor,
        writing.written_by,
        because,
        |_, _| None,
        writing.stamp,
    )
}

/// Forget a plan its commit has recorded.
pub fn finish_web(plans: &Mutex<Plans>, plan: &Plan) {
    plans
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .finish(&plan.basis.corpus, &plan.id);
}

/// What a sweep answers.
pub fn web_sweep_result(applied: &Applied) -> Json {
    sweep_result(applied)
}

fn cancelled(progress: Option<&crate::source_runs::Progress>) -> Result<(), Web> {
    let Some(progress) = progress else {
        return Ok(());
    };
    progress.check().map_err(|failure| match failure {
        crate::source_runs::Failure::Cancelled(detail)
        | crate::source_runs::Failure::Refused(detail)
        | crate::source_runs::Failure::Failed(detail) => Web::Refused(detail),
    })
}

/// Confirm, retain and record one public-web sweep as its own writer job.
#[allow(clippy::too_many_arguments)]
pub fn sweep_web(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    acknowledge_binding_change: bool,
    progress: Option<&crate::source_runs::Progress>,
    because: &str,
    proposed: Option<&Map<String, Json>>,
    revision_because: Option<&str>,
) -> Result<Json, Web> {
    let sweep = confirm_web_sweep(
        record,
        plans,
        now,
        collection,
        plan_id,
        proposed,
        acknowledge_binding_change,
    )?;
    cancelled(progress)?;
    crate::source_acquisition::retain(brain, &sweep.plan.survey)?;
    cancelled(progress)?;
    let root = brain.to_path_buf();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let because = because.to_owned();
    let revision_because = revision_because.map(str::to_owned);
    let job = sweep.clone();
    let applied = writer
        .run(move |tx| {
            commit_web_sweep(
                tx,
                &job,
                Writing {
                    brain: &root,
                    now,
                    actor: &actor,
                    written_by: written_by.as_deref(),
                    stamp: &source_records::unstamped,
                },
                &because,
                revision_because.as_deref(),
            )
        })
        .map_err(|error| error.to_string())?;
    finish_web(plans, &sweep.plan);
    Ok(sweep_result(&applied))
}

/// Confirm an existing optional public-web survey through the generic Rust Source writer.
#[allow(clippy::too_many_arguments)]
pub fn sweep_existing_web_because(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    acknowledge_binding_change: bool,
    progress: Option<&crate::source_runs::Progress>,
    because: &str,
) -> Result<Json, String> {
    sweep_web(
        record,
        writer,
        brain,
        plans,
        now,
        collection,
        plan_id,
        actor,
        written_by,
        acknowledge_binding_change,
        progress,
        because,
        None,
        None,
    )
    .map_err(|why| why.words("public-web"))
}

/// A confirmed draft.
#[derive(Clone, Debug)]
pub struct WebDraft {
    pub plan: Arc<Plan>,
    pub connector: String,
    pub name: String,
    scope: WebScope,
}

/// The draft a confirmation names, with the plan it was previewed as. `connector`, when given,
/// must be the draft's.
pub fn confirm_web_draft(
    plans: &Mutex<Plans>,
    now: f64,
    corpus: &str,
    draft: &str,
    plan_id: &str,
    connector: Option<&str>,
) -> Result<WebDraft, Web> {
    let mut plans = plans.lock().unwrap_or_else(PoisonError::into_inner);
    let held = plans.draft_connector(now, corpus, draft);
    let Some(held) = held.filter(|held| connector.is_none_or(|asked| asked == held)) else {
        let named = mentis_record::pyjson::repr(draft).unwrap_or_else(|| format!("{draft:?}"));
        return Err(refused(format!(
            "{named} is not a preview this server holds (a restart forgets previews); preview it again"
        )));
    };
    let plan = plans
        .candidate(now, corpus, plan_id)
        .ok()
        .filter(|plan| plan.basis.collection == draft);
    let Some(plan) = plan else {
        return Err(refused(format!(
            "{plan_id} is not what would be recorded now: the preview was superseded, lost or \
             expired. Nothing was declared. Preview again."
        )));
    };
    let list = |key: &str| {
        plan.basis
            .scope
            .get(key)
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let name = plan
        .basis
        .scope
        .get("name")
        .and_then(Json::as_str)
        .ok_or_else(|| refused("the draft lost its collection name"))?
        .to_owned();
    let scope = WebScope {
        include: list("include"),
        exclude: list("exclude"),
        options: plan
            .basis
            .scope
            .get("options")
            .and_then(Json::as_object)
            .cloned()
            .ok_or_else(|| refused("the draft lost its options"))?,
    };
    Ok(WebDraft {
        connector: held,
        name,
        scope,
        plan,
    })
}

/// What a confirmed draft became.
#[derive(Debug)]
pub struct WebAcquired {
    pub applied: Applied,
    pub collection: String,
    pub declaration: String,
}

impl WebAcquired {
    /// `acquire_new`'s answer.
    pub fn result(&self, draft: &WebDraft) -> Json {
        let mut result = sweep_result(&self.applied);
        result["collection"] = Json::String(self.collection.clone());
        result["declaration"] = Json::String(self.declaration.clone());
        result["binding"] = Json::String(PUBLIC_WEB_BINDING.into());
        result["name"] = Json::String(draft.name.clone());
        result
    }
}

/// Declare a confirmed draft's collection and record its first sweep, in the caller's transaction.
pub fn commit_web_draft(
    tx: &mut Txn<'_>,
    draft: &WebDraft,
    writing: Writing<'_>,
) -> Result<WebAcquired, WriteError> {
    let collection = format!(
        "col-{}",
        crate::mars::links::random_hex(6).map_err(|detail| WriteError::Unsure { detail })?
    );
    let (_, declaration) = source_records::append_declaration_stamped(
        tx,
        writing.now,
        writing.actor,
        writing.written_by,
        &collection,
        &draft.name,
        &draft.connector,
        &draft.scope.include,
        &draft.scope.exclude,
        Some(&draft.scope.options),
        writing.stamp,
    )?;
    let survey = &draft.plan.survey;
    let withheld = survey.withheld.keys().cloned().collect();
    let applied = source_sweep::apply_stamped(
        tx,
        writing.brain,
        writing.now,
        &format!("{}:{collection}", draft.connector),
        &collection,
        &draft.connector,
        &survey.observations,
        |object| survey.examined(object),
        &withheld,
        &serde_json::json!({
            "declaration": declaration, "revision": null, "within": null
        }),
        sweep_detail(&draft.plan, &draft.connector, &declaration, false, None),
        writing.actor,
        writing.written_by,
        SWEEP_BECAUSE,
        |_, _| None,
        writing.stamp,
    )?;
    Ok(WebAcquired {
        applied,
        collection,
        declaration,
    })
}

/// Confirm, retain and record one draft as its own writer job (the owner's route).
#[allow(clippy::too_many_arguments)]
pub fn acquire_new_web(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    draft: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    progress: Option<&crate::source_runs::Progress>,
) -> Result<Json, Web> {
    let confirmed = confirm_web_draft(plans, now, record.corpus_id(), draft, plan_id, None)?;
    cancelled(progress)?;
    crate::source_acquisition::retain(brain, &confirmed.plan.survey)?;
    cancelled(progress)?;
    let root = brain.to_path_buf();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let job = confirmed.clone();
    let acquired = writer
        .run(move |tx| {
            commit_web_draft(
                tx,
                &job,
                Writing {
                    brain: &root,
                    now,
                    actor: &actor,
                    written_by: written_by.as_deref(),
                    stamp: &source_records::unstamped,
                },
            )
        })
        .map_err(|error| error.to_string())?;
    finish_web(plans, &confirmed.plan);
    Ok(acquired.result(&confirmed))
}

/// A scope revision recorded without a sweep: the next plan uses it.
#[derive(Clone, Debug)]
pub struct WebRevision {
    pub of: WebCollection,
    pub scope: WebScope,
    because: Option<String>,
}

/// `revise_scope(...)`'s checks. `options`, when given, are the connector's to check over those in
/// force; without them the revision keeps those, and the optional host isn't asked.
pub fn confirm_web_revision(
    record: &dyn RecordReader,
    collection: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Json>,
    because: Option<&str>,
) -> Result<WebRevision, Web> {
    let of = web_collection(record, collection)?;
    let scope = match options {
        Some(options) => checked_scope(
            &of.connector,
            Some(include),
            Some(exclude),
            (&[], &[]),
            options,
            Some(&of.effective.options),
        )?,
        None => WebScope {
            include: source_records::patterns(Some(include), &[])?,
            exclude: source_records::patterns(Some(exclude), &[])?,
            options: of.effective.options.clone(),
        },
    };
    if scope == WebScope::from(&of.effective) {
        return Err(refused(
            "that is already this collection's scope; nothing was recorded",
        ));
    }
    Ok(WebRevision {
        of,
        scope,
        because: because.map(str::to_owned),
    })
}

/// Record a checked revision in the caller's transaction, over the scope it was checked against.
/// Answers `revise_scope`'s own.
pub fn commit_web_revision(
    tx: &mut Txn<'_>,
    revision: &WebRevision,
    writing: Writing<'_>,
) -> Result<Json, WriteError> {
    let effective = &revision.of.effective;
    let collection = revision
        .of
        .declaration
        .detail
        .get("collection")
        .and_then(Json::as_str)
        .unwrap_or_default();
    let current = source_records::current_scope_act(tx, collection)?;
    if current.as_ref().map(|(act, _)| act.as_str()) != Some(effective.act.as_str()) {
        return Err(WriteError::Refused {
            detail: "this collection's scope was revised meanwhile; read it and revise again."
                .into(),
        });
    }
    let scope = &revision.scope;
    let act = source_records::append_revision_stamped(
        tx,
        writing.now,
        &revision.of.declaration,
        effective,
        writing.actor,
        writing.written_by,
        &scope.include,
        &scope.exclude,
        &scope.options,
        revision.because.as_deref(),
        writing.stamp,
    )?;
    Ok(serde_json::json!({
        "collection": collection,
        "revision": act,
        "scope": {
            "include": scope.include, "exclude": scope.exclude, "options": scope.options,
            "act": act, "declaration": effective.declaration, "revision": act,
            "revised_by": writing.actor, "at": writing.now
        }
    }))
}

/// A declaration's `checked_options(options)` (`lifecycle.declare`'s `extra`): the connector's own
/// check of the options as given, after the patterns it declares.
pub fn declared_options(
    connector: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Json>,
) -> Result<Map<String, Json>, Web> {
    checked_scope(
        connector,
        Some(include),
        Some(exclude),
        (&["*"], &[]),
        options.unwrap_or(&Json::Null),
        None,
    )
    .map(|scope| scope.options)
}
