//! `write_source` through the Rust door's three steps (`source_write::{admit, prepare, commit}`)
//! against Python's door (`/api/worker`, `opkeys.keyed` around `worker._operate`): one script on
//! two copies of one seeded Brain, over one canned network and Mentis's own optional host. The same
//! status and body for every step and the same rows afterwards, identities and times apart. Then,
//! what only the native writer has to hold: an absent host is "unavailable" with nothing written,
//! a plan or an authority gone stale between the fetch and the write refuses it, one key runs once
//! at a time, and a resend fetches nothing.

use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::Grant;
use mentis_server::source_acquisition::Plans;
use mentis_server::source_write::{self, Admitted, InFlight, Prepared, World};
use mentis_server::{front, leases::Answer};
use serde_json::{Value, json};

const T0: f64 = 1_795_000_300.5;
const FEED: &str = "https://orchard.example/feed.xml";
const PAGE: &str = "https://kiln.example/glaze";
const SEARCH: &str = "orchard blossom";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn support(name: &str) -> PathBuf {
    repo_root()
        .join("crates/mentis-server/tests/support")
        .join(name)
}

fn interpreter() -> String {
    std::env::var("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn python() -> Command {
    let mut command = Command::new(interpreter());
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn side(args: &[&str], pages: &Path) -> Value {
    let done = python()
        .arg(support("source_write_side.py"))
        .args(args)
        .env("MENTIS_STUB_PAGES", pages)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

/// Python's server answering one step per line.
struct Oracle {
    process: Child,
    said: BufReader<ChildStdout>,
    ask: Option<ChildStdin>,
}

impl Oracle {
    fn start(root: &Path, pages: &Path, asked: &Path) -> Oracle {
        let mut process = python()
            .arg(support("source_write_side.py"))
            .arg("run")
            .arg(root)
            .env("MENTIS_STUB_PAGES", pages)
            .env("MENTIS_STUB_ASKED", asked)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let said = BufReader::new(process.stdout.take().unwrap());
        let ask = process.stdin.take();
        Oracle { process, said, ask }
    }

    fn call(&mut self, grant: &Value, args: &Value) -> (u16, Value) {
        let ask = self.ask.as_mut().unwrap();
        writeln!(ask, "{}", json!({"grant": grant, "args": args})).unwrap();
        ask.flush().unwrap();
        let mut line = String::new();
        self.said.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).expect("Python answered a step");
        (
            u16::try_from(answer["status"].as_u64().unwrap()).unwrap(),
            answer["body"].clone(),
        )
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        drop(self.ask.take());
        let _ = self.process.wait();
    }
}

/// The Rust side: one writer over its own copy, the door's three steps in the door's order.
struct Native {
    root: PathBuf,
    writer: Writer,
    reader: Arc<dyn mentis_record::RecordReader>,
    plans: Mutex<Plans>,
    ids: u64,
    clock: f64,
}

fn grant_of(grant: &Value) -> Grant {
    let text = |key: &str| grant[key].as_str().map(str::to_owned);
    Grant {
        scope: text("scope").unwrap(),
        participant: text("participant"),
        execution: text("execution"),
        runtime: text("runtime"),
        expectation: text("expectation"),
        conversation: text("conversation"),
        delivered: None,
        operations: grant["operations"].as_array().map(|ops| {
            ops.iter()
                .map(|op| op.as_str().unwrap().to_owned())
                .collect()
        }),
        run: None,
        persona: None,
        host: text("host"),
    }
}

impl Native {
    fn world_ids(&mut self) -> (f64, u64) {
        self.clock += 1.0;
        self.ids += 1000;
        (self.clock, self.ids)
    }

    fn admit(&mut self, grant: &Grant, args: &pyjson::Py) -> Admitted {
        let (now, base) = self.world_ids();
        let (root, grant, args) = (self.root.clone(), grant.clone(), args.clone());
        self.writer
            .run(move |tx| {
                let mut n = base;
                let mut next = |prefix: &str| {
                    n += 1;
                    format!("{prefix}-{n:012x}")
                };
                let mut world = World {
                    now,
                    new_id: &mut next,
                };
                source_write::admit(tx, &root, &grant, &args, &mut world)
            })
            .unwrap()
    }

    fn prepare(&mut self, args: &pyjson::Py) -> Result<Prepared, Answer> {
        let (now, _) = self.world_ids();
        source_write::prepare(&*self.reader, &self.root, &self.plans, now, args)
    }

    fn commit(&mut self, grant: &Grant, args: &pyjson::Py, prepared: Prepared) -> Answer {
        let (now, base) = self.world_ids();
        let (root, grant, args) = (self.root.clone(), grant.clone(), args.clone());
        let prepared = Arc::new(prepared);
        let recording = prepared.clone();
        let ran = self.writer.run(move |tx| {
            let mut n = base + 500;
            let mut next = |prefix: &str| {
                n += 1;
                format!("{prefix}-{n:012x}")
            };
            let mut world = World {
                now,
                new_id: &mut next,
            };
            source_write::commit(tx, &root, &grant, &args, &recording, &mut world)
        });
        match ran {
            Ok(answer) => {
                if answer.status == 200 {
                    source_write::finish(&self.plans, &prepared);
                }
                answer
            }
            Err(error) => source_write::refusal(error).unwrap(),
        }
    }

    fn call(&mut self, grant: &Value, args: &Value) -> (u16, Value) {
        let grant = grant_of(grant);
        let args = pyjson::loads(&args.to_string()).unwrap();
        let answer = match self.admit(&grant, &args) {
            Admitted::Answered(answer) => answer,
            Admitted::Proceed => match self.prepare(&args) {
                Err(refused) => refused,
                Ok(prepared) => self.commit(&grant, &args, prepared),
            },
        };
        (
            answer.status,
            serde_json::from_str(&answer.body.dumps()).unwrap(),
        )
    }
}

/// Ids and times, which each side makes for itself, said as their kind.
fn normal(value: &Value) -> Value {
    const KINDS: [&str; 9] = [
        "draft-", "plan-", "col-", "opr-", "adm-", "batch-", "ent-", "bnd-", "exe-",
    ];
    fn words(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        'scan: while !rest.is_empty() {
            for kind in KINDS {
                if let Some(after) = rest.strip_prefix(kind) {
                    let hex = after.bytes().take_while(u8::is_ascii_hexdigit).count();
                    if hex >= 8 {
                        out.push_str(&format!("<{kind}>"));
                        rest = &after[hex..];
                        continue 'scan;
                    }
                }
            }
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
        out
    }
    match value {
        Value::String(text) => Value::String(words(text)),
        Value::Number(n) if n.as_f64().is_some_and(|n| n > 1.7e9) => json!("<time>"),
        Value::Array(items) => Value::Array(items.iter().map(normal).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (words(key), normal(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn rss(extra: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel>\
         <title>Orchard Weekly</title>\
         <item><title>Blossom arrives early</title><link>https://orchard.example/blossom</link>\
         <guid isPermaLink=\"false\">tag:orchard.example,2026:1</guid>\
         <pubDate>Tue, 24 Nov 2026 09:00:00 GMT</pubDate>\
         <description>The first blossom.{extra}</description></item>\
         <item><title>Pruning in frost</title><link>https://orchard.example/pruning</link>\
         <guid>tag:orchard.example,2026:2</guid>\
         <pubDate>Mon, 02 Nov 2026 07:30:00 GMT</pubDate><description>Short days.</description>\
         </item></channel></rss>"
    )
}

fn write_pages(path: &Path, extra: &str, search: &str) {
    let mut pages = serde_json::Map::new();
    pages.insert(FEED.into(), json!(rss(extra)));
    pages.insert(
        PAGE.into(),
        json!("<html><head><title>Glaze</title></head><body><p>A satin matte.</p></body></html>"),
    );
    pages.insert(search.into(), json!(rss("")));
    std::fs::write(path, Value::Object(pages).to_string()).unwrap();
}

#[derive(Clone, Copy, PartialEq)]
enum Same {
    /// The whole body, identities and times apart.
    Body,
    /// The status and the refusal's boundary: the words name a plan, which each side numbers and
    /// checks its own way (Python fetches again at the confirmation; Rust holds what was seen).
    Boundary,
}

struct Both {
    oracle: Oracle,
    native: Native,
    differing: Vec<String>,
}

impl Both {
    /// One step on each side, each given its own earlier answers' identities.
    fn step(
        &mut self,
        name: &str,
        grant: &Value,
        same: Same,
        status: u16,
        args: impl Fn(usize) -> Value,
    ) -> [Value; 2] {
        let (python_status, python) = self.oracle.call(grant, &args(0));
        let (rust_status, rust) = self.native.call(grant, &args(1));
        if python_status != status || rust_status != status {
            self.differing.push(format!(
                "{name}: expected {status}; Python {python_status} {python}; Rust {rust_status} {rust}"
            ));
        } else if same == Same::Body && normal(&python) != normal(&rust) {
            self.differing.push(format!(
                "{name}:\n  Python {}\n  Rust   {}",
                normal(&python),
                normal(&rust)
            ));
        } else if same == Same::Boundary
            && python["refusal"]["boundary"] != rust["refusal"]["boundary"]
        {
            self.differing
                .push(format!("{name}: Python {python}; Rust {rust}"));
        }
        [python, rust]
    }
}

fn with(base: Value, more: Value) -> Value {
    let mut base = base.as_object().unwrap().clone();
    base.extend(more.as_object().unwrap().clone());
    Value::Object(base)
}

#[test]
fn write_source_answers_and_records_as_python_does() {
    let scratch =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("source-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let pages = scratch.join("pages.json");
    let (asked_python, asked_rust) = (scratch.join("asked-python"), scratch.join("asked-rust"));
    // The search address is the provider's, which Python names.
    let named = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.sources import feeds, fetch\nprint(fetch.canonical_url(feeds.address_for(sys.argv[1], None)))")
        .arg(SEARCH)
        .output()
        .unwrap();
    let search = String::from_utf8(named.stdout).unwrap().trim().to_owned();
    write_pages(&pages, "", &search);

    let base = scratch.join("base");
    let ids = side(&["seed", base.to_str().unwrap()], &pages);
    let (python_root, rust_root) = (scratch.join("python"), scratch.join("rust"));
    copy(&base, &python_root);
    copy(&base, &rust_root);
    let from = |root: &Path| {
        let got = side(&["dump", root.to_str().unwrap(), "0", "0"], &pages);
        (
            got["last"][0].as_u64().unwrap().to_string(),
            got["last"][1].as_u64().unwrap().to_string(),
        )
    };
    let seeded = from(&base);

    // This binary's one test sets what the capability host the Rust side starts is told.
    unsafe {
        std::env::set_var(
            "MENTIS_CAPABILITY_HOST",
            format!(
                "{} {}",
                interpreter(),
                support("source_write_host.py").display()
            ),
        );
        std::env::set_var("PYTHONPATH", repo_root());
        std::env::set_var("PYTHONDONTWRITEBYTECODE", "1");
        std::env::set_var("PYTHONIOENCODING", "utf-8");
        std::env::set_var("MENTIS_STUB_PAGES", &pages);
        std::env::set_var("MENTIS_STUB_ASKED", &asked_rust);
    }

    let (writer, task) = Writer::open(&rust_root, WriterConfig::default()).unwrap();
    let reader: Arc<dyn mentis_record::RecordReader> =
        front::brain::open::<front::brain::Opener>(&rust_root).unwrap();
    let mut both = Both {
        oracle: Oracle::start(&python_root, &pages, &asked_python),
        native: Native {
            root: rust_root.clone(),
            writer: writer.clone(),
            reader: reader.clone(),
            plans: Mutex::new(Plans::production()),
            ids: 0x0a00_0000_0000,
            clock: T0,
        },
        differing: Vec::new(),
    };

    let id = |key: &str| ids[key].as_str().unwrap().to_owned();
    let ada = json!({
        "scope": "organising", "operations": ["write_source"], "participant": id("ada"),
        "runtime": "codex", "execution": "source-writer-0001",
        "conversation": id("conversation")
    });
    let session = json!({
        "scope": "manual-session", "operations": ["write_source", "coordinate"],
        "participant": id("session"), "runtime": "claude",
        "execution": id("session_execution"), "host": "bench"
    });
    let preview = json!({
        "action": "preview", "connector": "rss-atom", "name": "Orchard",
        "include": ["*"], "exclude": [], "options": {"feeds": [FEED]}
    });

    // Refused before anything is fetched or written.
    for (name, args) in [
        ("bad action", json!({"action": "bind"})),
        ("no action", json!({})),
        ("action list", json!({"action": []})),
        (
            "unknown argument",
            with(
                preview.clone(),
                json!({"actor": "human", "written_by": "x"}),
            ),
        ),
        (
            "filesystem",
            json!({"action": "preview", "connector": "filesystem", "name": "P"}),
        ),
        (
            "needs a name",
            json!({"action": "preview", "connector": "rss-atom"}),
        ),
        ("blank name", with(preview.clone(), json!({"name": "  "}))),
        (
            "include text",
            with(preview.clone(), json!({"include": "*"})),
        ),
        (
            "exclude numbers",
            with(preview.clone(), json!({"exclude": [1]})),
        ),
        (
            "options list",
            with(preview.clone(), json!({"options": []})),
        ),
        (
            "options null",
            with(preview.clone(), json!({"options": null})),
        ),
        (
            "options unknown",
            with(preview.clone(), json!({"options": {"bogus": 1}})),
        ),
        (
            "options nested",
            with(preview.clone(), json!({"options": {"since": []}})),
        ),
        (
            "loopback",
            with(
                preview.clone(),
                json!({"options": {"feeds": ["http://127.0.0.1/feed"]}}),
            ),
        ),
        (
            "no options",
            json!({"action": "preview", "connector": "rss-atom", "name": "x"}),
        ),
        ("no feeds", with(preview.clone(), json!({"options": {}}))),
        (
            "empty pattern",
            with(preview.clone(), json!({"include": [" "]})),
        ),
        (
            "bad since",
            with(
                preview.clone(),
                json!({"options": {"feeds": [FEED], "since": "May"}}),
            ),
        ),
        (
            "local",
            json!({"action": "plan", "collection": id("local")}),
        ),
        (
            "unknown collection",
            json!({"action": "plan", "collection": "col-none"}),
        ),
        (
            "scope text",
            json!({"action": "plan", "collection": "col-none", "scope": {"include": "*"}}),
        ),
        (
            "scope extra",
            json!({"action": "plan", "collection": "col-none", "scope": {"within": 1}}),
        ),
        (
            "extra authority",
            json!({"action": "sweep", "collection": "col-none", "plan": "x",
            "acknowledge_binding_change": true}),
        ),
        (
            "nothing answers",
            with(
                preview.clone(),
                json!({"options": {"feeds": ["https://gone.example/feed"]}}),
            ),
        ),
        (
            "a draft nobody holds",
            json!({"action": "acquire", "connector": "rss-atom",
            "draft": "draft-000000000000", "plan": "plan-000000000000000000000000"}),
        ),
        (
            "under, dispatched",
            with(preview.clone(), json!({"under": "opr-000000000000"})),
        ),
        ("a bad key", with(preview.clone(), json!({"op_key": 5}))),
    ] {
        let mut args = args;
        if args.get("op_key").is_none() {
            args["op_key"] = json!(format!("refused {name}"));
        }
        both.step(name, &ada, Same::Body, 403, |_| args.clone());
    }
    for (name, grant) in [
        (
            "worker scope",
            with(ada.clone(), json!({"scope": "worker"})),
        ),
        (
            "coordinate only",
            with(ada.clone(), json!({"operations": ["coordinate"]})),
        ),
        (
            "no operations",
            with(ada.clone(), json!({"operations": []})),
        ),
        (
            "magnet",
            with(ada.clone(), json!({"scope": "magnet:mag-265878e92e5c987c"})),
        ),
        (
            "quick ask",
            with(ada.clone(), json!({"scope": "transient-read"})),
        ),
        ("nobody", with(ada.clone(), json!({"participant": null}))),
    ] {
        both.step(name, &grant, Same::Body, 403, |_| {
            with(preview.clone(), json!({"op_key": name}))
        });
    }

    // A new collection: previewed, confirmed, resent.
    let keyed = with(preview.clone(), json!({"op_key": "preview-once"}));
    let seen = both.step("preview", &ada, Same::Body, 200, |_| keyed.clone());
    let again = both.step("preview resent", &ada, Same::Body, 200, |_| keyed.clone());
    assert_eq!(again[1]["replayed"], true, "{}", again[1]);
    assert_eq!(again[1]["draft"], seen[1]["draft"]);
    both.step("key reused", &ada, Same::Body, 403, |_| {
        with(keyed.clone(), json!({"name": "Another"}))
    });
    let acquire = |side: usize, plan: Option<&str>, key: &str, seen: &[Value; 2]| {
        json!({
            "action": "acquire", "connector": "rss-atom", "draft": seen[side]["draft"],
            "plan": plan.map_or(seen[side]["plan"].clone(), |plan| json!(plan)), "op_key": key
        })
    };
    both.step("another plan", &ada, Same::Boundary, 403, |side| {
        acquire(
            side,
            Some("plan-000000000000000000000000"),
            "bad-plan",
            &seen,
        )
    });
    let made = both.step("acquire", &ada, Same::Body, 200, |side| {
        acquire(side, None, "acquire-once", &seen)
    });
    let replayed = both.step("acquire resent", &ada, Same::Body, 200, |side| {
        acquire(side, None, "acquire-once", &seen)
    });
    assert_eq!(replayed[1]["admitted"], made[1]["admitted"]);
    let of = |side: usize, more: Value| with(json!({"collection": made[side]["collection"]}), more);

    // Plans and sweeps of it, unchanged and then moved.
    both.step("plan unchanged", &ada, Same::Body, 200, |side| {
        of(side, json!({"action": "plan"}))
    });
    write_pages(&pages, " A newly measured discovery.", &search);
    let planned = both.step("plan moved", &ada, Same::Body, 200, |side| {
        of(side, json!({"action": "plan", "op_key": "plan-moved"}))
    });
    both.step("sweep another plan", &ada, Same::Boundary, 403, |side| {
        of(
            side,
            json!({"action": "sweep", "plan": "plan-000000000000000000000000"}),
        )
    });
    both.step("sweep", &ada, Same::Body, 200, |side| {
        of(
            side,
            json!({"action": "sweep", "plan": planned[side]["plan"],
            "because": "the orchard moved", "op_key": "sweep-once"}),
        )
    });
    both.step("sweep resent", &ada, Same::Body, 200, |side| {
        of(
            side,
            json!({"action": "sweep", "plan": planned[side]["plan"],
            "because": "the orchard moved", "op_key": "sweep-once"}),
        )
    });
    for (name, args) in [
        (
            "planned within",
            json!({"action": "plan", "within": "docs"}),
        ),
        (
            "swept within",
            json!({"action": "sweep", "within": "docs", "plan": "x"}),
        ),
        (
            "scope in force",
            json!({"action": "plan", "scope": {"include": ["*"]}}),
        ),
        ("scope empty", json!({"action": "plan", "scope": {}})),
        (
            "scope options unknown",
            json!({"action": "plan", "scope": {"options": {"bogus": 1}}}),
        ),
        (
            "scope options null",
            json!({"action": "plan", "scope": {"options": null}}),
        ),
        (
            "scope pattern empty",
            json!({"action": "plan", "scope": {"exclude": [""]}}),
        ),
        (
            "revise to the same",
            json!({"action": "revise_scope", "include": ["*"], "exclude": []}),
        ),
        (
            "revise without exclude",
            json!({"action": "revise_scope", "include": ["*"]}),
        ),
        (
            "revise bad options",
            json!({"action": "revise_scope", "include": ["*"], "exclude": [],
            "options": {"since": "soon"}}),
        ),
    ] {
        both.step(name, &ada, Same::Body, 403, |side| {
            of(side, with(args.clone(), json!({"op_key": name})))
        });
    }

    // A proposed scope: planned, refused without it, swept with it.
    let scope = json!({"include": ["*"], "options": {"since": "2026-11-15"}});
    let proposed = both.step("plan a scope", &ada, Same::Body, 200, |side| {
        of(side, json!({"action": "plan", "scope": scope}))
    });
    both.step("sweep without it", &ada, Same::Boundary, 403, |side| {
        of(
            side,
            json!({"action": "sweep", "plan": proposed[side]["plan"], "op_key": "no-scope"}),
        )
    });
    both.step("sweep with it", &ada, Same::Body, 200, |side| {
        of(
            side,
            json!({"action": "sweep", "plan": proposed[side]["plan"], "scope": scope,
            "because": "from mid November", "op_key": "with-scope"}),
        )
    });
    both.step("revise", &ada, Same::Body, 200, |side| {
        of(
            side,
            json!({"action": "revise_scope", "include": ["*"], "exclude": ["x/*"],
            "options": {"since": "2026-11-01"}, "because": "a wider window", "op_key": "revise"}),
        )
    });
    both.step("revise patterns", &ada, Same::Body, 200, |side| {
        of(
            side,
            json!({"action": "revise_scope", "include": ["orchard\\*"], "exclude": []}),
        )
    });
    both.step("plan after revising", &ada, Same::Body, 200, |side| {
        of(side, json!({"action": "plan"}))
    });

    // Pages and searches.
    for (name, connector, options) in [
        ("web", "web", json!({"urls": [PAGE]})),
        ("search", "web-search", json!({"queries": [SEARCH]})),
    ] {
        let seen = both.step(&format!("{name} preview"), &ada, Same::Body, 200, |_| {
            json!({"action": "preview", "connector": connector, "name": name, "options": options})
        });
        both.step(
            &format!("{name} as another connector"),
            &ada,
            Same::Body,
            403,
            |side| {
                json!({"action": "acquire", "connector": "rss-atom", "draft": seen[side]["draft"],
                "plan": seen[side]["plan"]})
            },
        );
        let made = both.step(&format!("{name} acquire"), &ada, Same::Body, 200, |side| {
            json!({"action": "acquire", "connector": connector, "draft": seen[side]["draft"],
                "plan": seen[side]["plan"]})
        });
        both.step(
            &format!("{name} plan"),
            &ada,
            Same::Body,
            200,
            |side| json!({"action": "plan", "collection": made[side]["collection"]}),
        );
    }

    // A hand-started session: only under a request it recorded, and every act says so.
    let authorized = json!({"source": "request", "note": "the recorded request"});
    both.step("session without under", &session, Same::Body, 403, |_| {
        preview.clone()
    });
    both.step("session under nothing", &session, Same::Body, 403, |_| {
        with(preview.clone(), json!({"under": "opr-000000000000"}))
    });
    both.step("session authorization", &session, Same::Body, 403, |_| {
        with(
            preview.clone(),
            json!({"under": id("request"),
            "authorized_by": {"source": "nobody said so"}}),
        )
    });
    let carried = json!({"under": id("request"), "authorized_by": authorized});
    let seen = both.step("session preview", &session, Same::Body, 200, |_| {
        with(
            with(preview.clone(), carried.clone()),
            json!({"name": "Mine", "op_key": "s-1"}),
        )
    });
    let mine = both.step("session acquire", &session, Same::Body, 200, |side| {
        with(acquire(side, None, "s-2", &seen), carried.clone())
    });
    both.step("session revise", &session, Same::Body, 200, |side| {
        with(
            json!({"action": "revise_scope", "collection": mine[side]["collection"],
                "include": ["orchard*"], "exclude": [], "op_key": "s-3"}),
            carried.clone(),
        )
    });

    assert!(
        both.differing.is_empty(),
        "{} steps differ:\n{}",
        both.differing.len(),
        both.differing.join("\n")
    );

    // The record, row for row.
    let rows = |root: &Path| {
        let mut got = side(
            &["dump", root.to_str().unwrap(), &seeded.0, &seeded.1],
            &pages,
        );
        // A key's digest is of the arguments, which name each side's own plan and draft.
        for act in got["acts"].as_array_mut().unwrap() {
            if act["act"] == "operation-keyed" {
                act["detail"].as_object_mut().unwrap().remove("digest");
            }
        }
        got.as_object_mut().unwrap().remove("last");
        normal(&got)
    };
    let (python_rows, rust_rows) = (rows(&python_root), rows(&rust_root));
    for table in ["entries", "acts"] {
        let (python, rust) = (
            python_rows[table].as_array().unwrap(),
            rust_rows[table].as_array().unwrap(),
        );
        for (at, (one, other)) in python.iter().zip(rust).enumerate() {
            assert_eq!(one, other, "{table} row {at} differs");
        }
        assert_eq!(python.len(), rust.len(), "{table}: another number of rows");
        assert!(!rust.is_empty());
    }
    native_only(
        &mut both.native,
        &ada,
        &preview,
        made[1]["collection"].clone(),
        &asked_rust,
        &pages,
    );

    drop(both);
    drop(reader);
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(&scratch);
}

/// What the native writer must hold that Python's one-transaction call never had to.
fn native_only(
    native: &mut Native,
    ada: &Value,
    preview: &Value,
    collection: Value,
    asked: &Path,
    pages: &Path,
) {
    let grant = grant_of(ada);
    let py = |value: Value| pyjson::loads(&value.to_string()).unwrap();
    let count =
        |root: &Path| side(&["dump", root.to_str().unwrap(), "0", "0"], pages)["last"].clone();
    let fetched = || {
        std::fs::read_to_string(asked)
            .unwrap_or_default()
            .lines()
            .count()
    };

    // A resend is answered from its key's act: nothing is fetched.
    let again = with(preview.clone(), json!({"op_key": "preview-once"}));
    let before = fetched();
    let (status, replayed) = native.call(ada, &again);
    assert_eq!((status, &replayed["replayed"]), (200, &json!(true)));
    assert_eq!(fetched(), before, "a resend fetched");

    // One key runs once at a time.
    let flights = Arc::new(InFlight::default());
    let one = InFlight::enter(&flights, &grant, &py(json!({"op_key": "k"}))).unwrap();
    assert!(InFlight::enter(&flights, &grant, &py(json!({"op_key": "k"}))).is_none());
    assert!(InFlight::enter(&flights, &grant, &py(json!({"op_key": "other"}))).is_some());
    assert!(InFlight::enter(&flights, &grant, &py(json!({}))).is_some());
    drop(one);
    assert!(InFlight::enter(&flights, &grant, &py(json!({"op_key": "k"}))).is_some());

    // Admission writes nothing.
    let before = count(&native.root);
    let args = py(json!({"action": "plan", "collection": collection, "op_key": "stale"}));
    assert!(matches!(native.admit(&grant, &args), Admitted::Proceed));
    assert_eq!(count(&native.root), before);

    // A scope revised between the plan and its write refuses the sweep, and records nothing.
    let (status, planned) = native.call(ada, &json!({"action": "plan", "collection": collection}));
    assert_eq!(status, 200, "{planned}");
    let sweep = py(json!({"action": "sweep", "collection": collection,
        "plan": planned["plan"], "op_key": "stale-sweep"}));
    let prepared = native.prepare(&sweep).unwrap();
    let (status, revised) = native.call(
        ada,
        &json!({"action": "revise_scope", "collection": collection,
            "include": ["orchard*"], "exclude": ["none"]}),
    );
    assert_eq!(status, 200, "{revised}");
    let before = count(&native.root);
    let refused = native.commit(&grant, &sweep, prepared);
    assert_eq!(refused.status, 403, "{}", refused.body.dumps());
    assert!(refused.body.dumps().contains("revised since the preview"));
    assert_eq!(count(&native.root), before, "a stale sweep wrote");

    // Authority taken back between the fetch and the write refuses it, and records nothing.
    let kept = py(with(
        preview.clone(),
        json!({"name": "Late", "op_key": "late"}),
    ));
    let prepared = native.prepare(&kept).unwrap();
    let mut narrowed = grant.clone();
    narrowed.operations = Some(Vec::new());
    let before = count(&native.root);
    let refused = native.commit(&narrowed, &kept, prepared);
    assert_eq!(refused.status, 403, "{}", refused.body.dumps());
    assert!(refused.body.dumps().contains("is not admissible"));
    assert_eq!(count(&native.root), before);
    // Nor is a kept answer replayed to a grant that no longer holds it.
    let refused = match native.admit(&narrowed, &py(again.clone())) {
        Admitted::Answered(answer) => answer,
        Admitted::Proceed => panic!("a narrowed grant was admitted"),
    };
    assert_eq!(refused.status, 403);

    // Without the optional host the call says "unavailable" and records nothing.
    let host = std::env::var_os("MENTIS_CAPABILITY_HOST").unwrap();
    unsafe { std::env::remove_var("MENTIS_CAPABILITY_HOST") };
    let before = count(&native.root);
    for args in [
        with(preview.clone(), json!({"op_key": "absent-1"})),
        json!({"action": "plan", "collection": collection, "op_key": "absent-2"}),
        json!({"action": "plan", "collection": collection,
            "scope": {"include": ["*"]}, "op_key": "absent-3"}),
        json!({"action": "revise_scope", "collection": collection, "include": ["*"],
            "exclude": [], "options": {"since": "2026-11-20"}, "op_key": "absent-4"}),
    ] {
        let (status, got) = native.call(ada, &args);
        assert_eq!(status, 403, "{got}");
        assert!(
            got["refusal"]["why"]
                .as_str()
                .is_some_and(|why| why.contains("capability is unavailable")),
            "{got}"
        );
    }
    assert_eq!(count(&native.root), before);
    // A revision that asks nothing of the connector needs no host.
    let (status, got) = native.call(
        ada,
        &json!({"action": "revise_scope", "collection": collection,
            "include": ["*"], "exclude": ["other"]}),
    );
    assert_eq!(status, 200, "{got}");
    unsafe { std::env::set_var("MENTIS_CAPABILITY_HOST", host) };
}
