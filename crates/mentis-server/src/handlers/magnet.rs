//! `GET /fluid/api/magnets/<id>/read?mode=summary|page&source=&cursor=&types=`: one Magnet's sources, in
//! `ReadClass::Background`, so it can't queue Fluid or an agent. Contract: `docs/magnets/M1-contract.md`.
//!
//! Only this reads the definition, and it never writes one. No definition is Python's to say, which
//! tells a client that has none to use its store (`magnets/<id>/read` is no route of Python's, so 404).
//! No class place at all is 503 Busy. A source out of its share says so itself, in a 200.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mentis_ops::magnet::{
    MagnetArgs, MagnetDefinition, MagnetMode, MagnetRead, NotADefinition, is_information_type,
    reads_objects,
};
use mentis_ops::pyjson::Py;
use mentis_ops::window::Prepared;
use mentis_ops::{Cursor, OpError, ReadClass, ReadRequest};
use mentis_record::READ_SCOPE_LIMIT;

use super::query::{Query, bad_request, from_read_error};
use super::{Ask, Context, Door, Reply, Route};
use crate::pressure;

pub const ROUTE: Route = Route {
    name: "magnet-read",
    door: Door::FluidGet,
    answer,
};

/// `POST /fluid/api/magnets/<id>/activate`. Its door reads a body and hands off to Python, which is the
/// connection's to do, so this is only the name a route table gives it: `front/activate.rs` has the rest.
pub const ACTIVATE: Route = Route {
    name: "magnet-activate",
    door: Door::FluidPost,
    answer: |_context, _ask| Reply::NotOwned,
};

/// The rest of a read, once its scope has gone: what extraction may take beyond the scope's limit.
const FINISH_WITHIN: Duration = Duration::from_secs(4);
/// `_checks.MAX_BYTES`: nothing Python keeps is larger.
const MOST_BYTES: u64 = 256 * 1024;

fn sent(status: u16, value: &Py) -> Reply {
    Reply::Answer {
        status,
        content_type: "application/json",
        body: value.dumps().into_bytes(),
    }
}

/// `presentation/magnets/<id>.json`. `<id>` is the op's own check of `mag-[A-Za-z0-9_-]{1,60}`, made by
/// `MagnetDefinition::parse` on what this read, and made here first so no other path is ever opened.
fn definition_path(context: &Context, id: &str) -> Option<PathBuf> {
    let well_formed = id.len() > 4
        && id.len() <= 64
        && id.starts_with("mag-")
        && id[4..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    well_formed.then(|| {
        context
            .window
            .root()
            .join("presentation")
            .join("magnets")
            .join(format!("{id}.json"))
    })
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let id = ask
        .path
        .strip_prefix("/fluid/api/magnets/")
        .and_then(|rest| rest.strip_suffix("/read"));
    let Some(path) = id.and_then(|id| definition_path(context, id)) else {
        return Reply::NotOwned;
    };
    let id = id.expect("a path came of it");
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= MOST_BYTES => {}
        _ => return Reply::NotOwned,
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Reply::NotOwned;
    };
    let magnet = match MagnetDefinition::parse(id, &text) {
        Ok(magnet) => magnet,
        Err(NotADefinition::Malformed(_)) => return Reply::NotOwned,
        // Never read as if it were this schema, and never left to a store path that would.
        Err(NotADefinition::LaterSchema(why)) => {
            return sent(200, &MagnetDefinition::all_unavailable(id, &why));
        }
    };

    // `mentis.magnet.read`'s own check, the one native check: a file Python calls Unreadable (or
    // only Python can read) is Python's to answer, never read here by a looser one.
    if !matches!(
        crate::magnet_scope::read_definition(context.window.root(), id),
        crate::magnet_scope::Definition::Config(_)
    ) {
        return Reply::NotOwned;
    }
    let mode = match query.first("mode").unwrap_or("summary") {
        "summary" => MagnetMode::Summary,
        "page" => {
            let types = match query.first("types") {
                None => None,
                Some(raw) => {
                    let words: Vec<String> = raw.split(',').map(str::to_owned).collect();
                    if let Some(odd) = words.iter().find(|w| !is_information_type(w)) {
                        return bad_request(&format!("types: {odd:?} is not an information type"));
                    }
                    Some(words)
                }
            };
            MagnetMode::Page {
                source: query.first("source").map(str::to_owned),
                types,
            }
        }
        other => return bad_request(&format!("mode is 'summary' or 'page', not {other:?}")),
    };
    let cursor = query.first("cursor").map(|c| Cursor(c.to_owned()));
    match read(context, magnet, mode, cursor, &ask.gone) {
        // A place in the class is the whole request's, and so is a bad cursor: 503 and 400. Anything
        // else a source says for itself.
        Err(error) => from_read_error(error),
        Ok(answer) => sent(200, &answer),
    }
}

/// The whole of one read of a checked definition, its objects included. A `GET` and an activation both
/// come through here: the first says what it found, and the second materializes it.
fn read(
    context: &Context,
    magnet: MagnetDefinition,
    mode: MagnetMode,
    cursor: Option<Cursor>,
    gone: &Arc<AtomicBool>,
) -> Result<Py, OpError> {
    let wants_objects = match &mode {
        MagnetMode::Summary => false,
        MagnetMode::Page { types, .. } => reads_objects(types.as_deref(), &magnet),
    };
    let bundle = if wants_objects {
        match pressure::patiently(pressure::patience(), || context.window.bundle()) {
            Ok(bundle) => Ok(bundle),
            Err(error) if pressure::under_pressure(&error) => return Err(error),
            Err(error) => Err(error.to_string()),
        }
    } else {
        Err("no objects were asked for".to_owned())
    };
    let op = MagnetRead {
        window: &context.window,
    };
    let mut read = pressure::patiently_while(
        pressure::patience(),
        || {
            let request = ReadRequest {
                args: MagnetArgs {
                    magnet: magnet.clone(),
                    mode: mode.clone(),
                    bundle: bundle.clone(),
                    gone: gone.clone(),
                },
                cursor: cursor.clone(),
                limit: None,
                deadline: Instant::now() + READ_SCOPE_LIMIT,
            };
            mentis_ops::run(&op, &*context.record, ReadClass::Background, &request)
        },
        // An activation and a GET both watch their client. Once it has gone,
        // release the request's lane immediately instead of spending its
        // remaining patience retrying an answer nobody can receive.
        |got| {
            !gone.load(Ordering::Relaxed)
                && matches!(got, Err(error) if pressure::under_pressure(error))
        },
    )?;
    let Prepared(plan) = read.rows.pop().expect("magnet_read answers one plan");
    let until = Instant::now() + FINISH_WITHIN;
    let stop = || Instant::now() >= until || gone.load(Ordering::Relaxed);
    Ok(plan.finish(&context.window, &stop))
}

/// What one activation materializes: every source's first page, as `mode=page` answers it with nothing
/// else asked. Python checked `magnet` and read its bytes once, so no file is read here.
pub(crate) fn activation_page(
    context: &Context,
    magnet: MagnetDefinition,
    gone: &Arc<AtomicBool>,
) -> Result<Py, OpError> {
    let mode = MagnetMode::Page {
        source: None,
        types: None,
    };
    read(context, magnet, mode, None, gone)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mentis_ops::window::Window;
    use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};

    use super::*;

    /// Every class at its cap.
    struct Full;

    impl RecordReader for Full {
        fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            Err(RecordError::Busy {
                class: "background",
            })
        }

        fn corpus_id(&self) -> &str {
            ""
        }
    }

    fn brain(name: &str, id: &str, definition: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("magnet-route-{name}-{}", std::process::id()));
        let folder = root.join("presentation").join("magnets");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{id}.json")), definition).unwrap();
        root
    }

    fn asking(root: &Path, id: &str, query: &str) -> Reply {
        let context = Context {
            dist: root.join("no-dist"),
            brain: root.join("brain"),
            record: Arc::new(Full),
            brain_key: Ok(None),
            snapshots: Arc::new(
                crate::front::snapshot::Snapshots::held_without_record_for_server_test(Arc::new(
                    crate::mars::runs::Runs::new(),
                )),
            ),
            window: Arc::new(Window::new(root, &root.join("no-dist"))),
            runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
        };
        crate::pressure::within(Duration::from_millis(25), || {
            answer(
                &context,
                &Ask {
                    gone: Arc::default(),
                    method: "GET".into(),
                    path: format!("/fluid/api/magnets/{id}/read"),
                    query: query.into(),
                    headers: Vec::new(),
                },
            )
        })
    }

    const GOOD: &str = r#"{"id":"mag-a","schema_version":1,
        "activation":{"mode":"manual"},"collection":{"mode":"one-time"},
        "conversation":"ent-b4a0d1538cad","identity":{"name":"Test"},
        "notifications":{"changes":false,"failures":false,"newItems":false},
        "presentation":{"renderer":"disc"},"processing":{"operations":[{"op":"extract"}]},
        "selection":{"informationTypes":["post"]},
        "sources":[{"kind":"conversation","conversation":"ent-1"}],
        "synthesis":{"mode":"manual"}}"#;

    fn says(reply: Reply) -> (u16, String) {
        match reply {
            Reply::Answer { status, body, .. } => (status, String::from_utf8(body).unwrap()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_definition_is_python_s_to_say_and_never_another_path() {
        let root = brain("none", "mag-a", GOOD);
        assert_eq!(asking(&root, "mag-b", ""), Reply::NotOwned);
        for odd in ["..%2Fx", "mag-a%2F..", "x", "mag-", "mag-a.from-ent-1"] {
            assert_eq!(asking(&root, odd, ""), Reply::NotOwned, "{odd}");
        }
        let broken = brain("broken", "mag-a", "{nope");
        assert_eq!(asking(&broken, "mag-a", ""), Reply::NotOwned);
        let once = r#"{"kind":"conversation","conversation":"ent-1"}"#;
        let twice = GOOD.replace(once, &format!("{once},{once}"));
        let repeated = brain("repeated", "mag-a", &twice);
        assert_eq!(asking(&repeated, "mag-a", ""), Reply::NotOwned);
    }

    /// F5: a file `mentis.magnet.read` calls Unreadable is Python's to answer, even where a
    /// looser reading would have taken it; and every real TEST definition is read (Busy comes
    /// of the full class, after the definition).
    #[test]
    fn the_one_native_check_decides_what_is_read() {
        let schema_bad = GOOD.replace(r#""renderer":"disc""#, r#""renderer":42"#);
        assert_ne!(schema_bad, GOOD);
        let root = brain("schema-bad", "mag-a", &schema_bad);
        assert_eq!(asking(&root, "mag-a", ""), Reply::NotOwned);
        let named = GOOD.replace(r#""id":"mag-a""#, r#""id":"mag-b""#);
        let root = brain("names-another", "mag-a", &named);
        assert_eq!(asking(&root, "mag-a", ""), Reply::NotOwned);
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../mentis-ops/tests/fixtures/test-brain-magnets");
        let mut seen = 0;
        for entry in std::fs::read_dir(fixtures).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let id = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let raw = std::fs::read_to_string(&path).unwrap();
            let root = brain(&format!("fixture-{id}"), &id, &raw);
            assert_eq!(asking(&root, &id, ""), Reply::Busy, "{id}");
            seen += 1;
        }
        assert_eq!(seen, 12);
    }

    #[test]
    fn a_full_class_is_503_for_the_whole_request() {
        let root = brain("busy", "mag-a", GOOD);
        assert_eq!(asking(&root, "mag-a", "mode=summary"), Reply::Busy);
    }

    #[test]
    fn a_bad_request_says_so_before_any_read() {
        let root = brain("bad", "mag-a", GOOD);
        assert_eq!(says(asking(&root, "mag-a", "mode=everything")).0, 400);
        assert_eq!(says(asking(&root, "mag-a", "mode=page&types=video")).0, 400);
    }

    #[test]
    fn a_definition_from_a_later_schema_is_unavailable_and_said() {
        let later = GOOD.replace("\"schema_version\":1", "\"schema_version\":9");
        let root = brain("later", "mag-a", &later);
        let (status, body) = says(asking(&root, "mag-a", ""));
        assert_eq!(status, 200);
        assert!(body.contains("schema_version 9"), "{body}");
        assert!(body.contains("\"unavailable\""), "{body}");
    }
}
