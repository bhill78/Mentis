//! Mentis's MCP bridge for a dispatched run, in Rust (M3 of the Rust-first plan,
//! `MIGRATION-PLAN.md`). It replaces `python -I -c "... mentis.worker.serve(...)"`, the one Python
//! process every agent run used to start.
//!
//! **It decides nothing about authority.** Every call goes to the server's one door,
//! `POST /api/worker`, under the grant this run was started with, and the door admits or refuses
//! it. What this side owns is exactly what `mentis.worker.serve` owned in dispatched mode:
//!
//! * the tools a run is SHOWN: `permits` (the run's own permitted names, decided by Foundation from
//!   the grant), intersected with the tools that exist. The tools are `mentis/worker.py`'s
//!   `ALL_TOOLS`, exported to `tools.json` by `tools/rust/export_mcp_tools.py`, so agents' prompts
//!   see the same names, schemas and words;
//! * the run's write keys and its in-memory outbox (`worker.write_key`, `outbox.MemoryOutbox`): a
//!   write is kept until answered and sent again, under its key, before the run's next call;
//! * the two operations that carry bytes, read and written in this worker's own directory;
//! * the words an agent is told when the wire fails, which say whether it may have been done.
//!
//! Byte parity with the Python bridge is tested by `crates/mentis-server/tests/mcp_bridge.rs`,
//! which drives both against one recording door.

// A `Failure` carries the words an agent is told; it is not on any hot path.
#![allow(clippy::result_large_err)]

pub mod files;
pub mod pyjson;
pub mod wire;

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pyjson::V;
use wire::{Door, Failure};

/// `mentis/worker.py`'s tools and the sets the bridge decides by, exported.
pub const EXPORT: &str = include_str!("../tools.json");

/// `outbox.MAX_AGE_S`: a kept write is given up after a week.
const MAX_AGE_S: f64 = 7.0 * 24.0 * 3600.0;

pub struct Surface {
    pub protocol: V,
    pub server_info: V,
    pub reads: Vec<String>,
    pub not_writes: HashSet<String>,
    pub content_keyed: HashSet<String>,
    pub max_bytes: u64,
    pub ask_timeout_s: u64,
    pub replayed_why: String,
    pub capability_header: String,
    pub tools: Vec<V>,
}

fn texts(v: Option<&V>) -> Vec<String> {
    match v {
        Some(V::List(items)) => items.iter().filter_map(V::as_text).collect(),
        _ => Vec::new(),
    }
}

fn number(v: Option<&V>) -> u64 {
    match v {
        Some(V::Int(d)) => d.parse().unwrap_or(0),
        _ => 0,
    }
}

/// The exported surface, read once.
pub fn surface() -> &'static Surface {
    static HELD: OnceLock<Surface> = OnceLock::new();
    HELD.get_or_init(|| {
        let v = pyjson::loads(EXPORT).expect("tools.json is JSON");
        Surface {
            protocol: v.get("protocol").cloned().expect("protocol"),
            server_info: v.get("server_info").cloned().expect("server_info"),
            reads: texts(v.get("reads")),
            not_writes: texts(v.get("not_writes")).into_iter().collect(),
            content_keyed: texts(v.get("content_keyed")).into_iter().collect(),
            max_bytes: number(v.get("max_bytes")),
            ask_timeout_s: number(v.get("ask_timeout_s")),
            replayed_why: v
                .get("replayed_why")
                .and_then(V::as_text)
                .expect("replayed_why"),
            capability_header: v
                .get("capability_header")
                .and_then(V::as_text)
                .expect("capability_header"),
            tools: match v.get("tools") {
                Some(V::List(t)) => t.clone(),
                _ => panic!("tools.json holds no tools"),
            },
        }
    })
}

/// How a run's bridge was started: `worker.boot_command`'s keywords, as flags.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub record: String,
    pub via: String,
    pub capability: String,
    pub permits: Option<Vec<String>>,
    pub scratch: Option<String>,
    pub project: Option<String>,
    pub execution: Option<String>,
}

pub const USAGE: &str = "usage: mentis-mcp --record <corpus> --via <http://host:port> \
--capability <grant> [--permits op,op,...] [--scratch DIR] [--project DIR] [--execution ID]\n\
A dispatched run's bridge. A hand-started session still uses tools/mcp_bridge.py.";

pub fn parse_args(argv: &[String]) -> Result<Config, String> {
    let mut c = Config::default();
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let value = argv.get(i + 1).cloned();
        let need = || {
            value
                .clone()
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag {
            "--record" => c.record = need()?,
            "--via" => c.via = need()?,
            "--capability" => c.capability = need()?,
            "--permits" => {
                c.permits = Some(
                    need()?
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                )
            }
            "--scratch" => c.scratch = Some(need()?),
            "--project" => c.project = Some(need()?),
            "--execution" => c.execution = Some(need()?),
            "--session" | "--participant" | "--host" | "--outbox" => {
                return Err(format!(
                    "{flag}: a hand-started session is served by tools/mcp_bridge.py, not this \
                     bridge (yet)\n{USAGE}"
                ));
            }
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
        i += 2;
    }
    if c.record.is_empty() || c.via.is_empty() || c.capability.is_empty() {
        return Err(format!(
            "--record, --via and --capability are required\n{USAGE}"
        ));
    }
    Ok(c)
}

/// One write kept until it is answered (`MemoryOutbox`).
struct Kept {
    key: String,
    op: V,
    args: V,
    at: f64,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `uuid.uuid4()`, from the process's OS-seeded hasher keys: unique per write, not a secret.
fn uuid4() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let half = |salt: u64| {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u64(salt);
        h.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        h.write_u32(std::process::id());
        h.finish()
    };
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&half(1).to_le_bytes());
    b[8..].copy_from_slice(&half(2).to_le_bytes());
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = files::hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

fn without_key(args: &V) -> V {
    let mut call = args.clone();
    call.remove("op_key");
    call
}

/// `outbox.derived_key`.
pub fn derived_key(execution: &str, op: &str, args: &V) -> String {
    let joined = format!(
        "{execution}\x1f{op}\x1f{}",
        pyjson::canonical(&without_key(args))
    );
    format!("run-{}", &files::sha256_hex(joined.as_bytes())[..40])
}

/// What one bridge holds for its run's life.
pub struct Bridge {
    config: Config,
    door: Door,
    workroot: PathBuf,
    also: Option<PathBuf>,
    execution: String,
    offered: Vec<V>,
    kept: Vec<Kept>,
    notices: Vec<String>,
}

#[derive(PartialEq)]
enum How {
    Agent,
    Kept,
    Derived,
    Fresh,
}

impl Bridge {
    pub fn new(config: Config) -> Result<Bridge, String> {
        let s = surface();
        let door = Door::new(
            &config.via,
            Duration::from_secs(s.ask_timeout_s),
            &s.capability_header,
        )?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let workroot = files::realpath(&config.scratch.as_ref().map_or(cwd, PathBuf::from));
        let also = config
            .project
            .as_ref()
            .map(|p| files::realpath(&PathBuf::from(p)));
        let execution = config.execution.clone().unwrap_or_else(|| {
            format!(
                "grant-{}",
                &files::sha256_hex(config.capability.as_bytes())[..24]
            )
        });
        let allowed: HashSet<String> = config
            .permits
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| s.reads.clone())
            .into_iter()
            .collect();
        let offered = s
            .tools
            .iter()
            .filter(|t| {
                t.get("name")
                    .and_then(V::as_text)
                    .is_some_and(|n| allowed.contains(&n))
            })
            .cloned()
            .collect();
        Ok(Bridge {
            config,
            door,
            workroot,
            also,
            execution,
            offered,
            kept: Vec::new(),
            notices: Vec::new(),
        })
    }

    fn is_write(name: &V) -> bool {
        match name {
            V::Str(_) => !surface().not_writes.contains(&pyjson::py_str(name)),
            _ => true,
        }
    }

    /// `_over_for`: one operation over the wire, with the two that carry bytes handled here.
    fn over_for(&self, name: &V, args: &V) -> Result<(V, Option<Vec<u8>>), Failure> {
        let cap = Some(self.config.capability.as_str());
        let named = name.as_text();
        if named.as_deref() == Some("return_artifact") {
            let sent = files::read_for_return(
                args,
                &self.workroot,
                self.also.as_deref(),
                surface().max_bytes,
            )?;
            return Ok((self.door.over(&self.config.record, name, &sent, cap)?, None));
        }
        if named.as_deref() == Some("read_artifact") {
            let got = self.door.over(&self.config.record, name, args, cap)?;
            let (meta, data) = files::materialise(&got, &self.workroot)?;
            return Ok((meta, Some(data)));
        }
        Ok((self.door.over(&self.config.record, name, args, cap)?, None))
    }

    fn pending(&mut self) -> usize {
        let t = now();
        self.kept.retain(|k| t - k.at <= MAX_AGE_S);
        self.kept.len()
    }

    fn ack(&mut self, key: &str) {
        self.kept.retain(|k| k.key != key);
    }

    /// One kept write sent again. False when its answer was lost again.
    fn resend(&mut self, at: usize) -> bool {
        let (key, op, args) = {
            let k = &self.kept[at];
            (k.key.clone(), k.op.clone(), k.args.clone())
        };
        if let Err(failure) = self.over_for(&op, &args) {
            if failure.lost() {
                return false;
            }
            self.notices.push(format!(
                "mentis outbox: a write kept from an earlier attempt -- {} (op_key {key}) -- was \
                 sent again and REFUSED, so it is not recorded: {}",
                pyjson::py_str(&op),
                failure.words()
            ));
        }
        self.ack(&key);
        eprintln!("mentis outbox: resent {} ({key})", pyjson::py_str(&op));
        true
    }

    /// Every kept write, oldest first, but `skip`.
    fn flush(&mut self, skip: Option<&str>) {
        self.pending();
        let keys: Vec<String> = self.kept.iter().map(|k| k.key.clone()).collect();
        for key in keys {
            if Some(key.as_str()) == skip {
                continue;
            }
            let Some(at) = self.kept.iter().position(|k| k.key == key) else {
                continue;
            };
            if !self.resend(at) {
                return;
            }
        }
    }

    /// `write_key`.
    fn write_key(&mut self, name: &V, args: &V) -> (V, How) {
        let mut args = args.clone();
        if let Some(V::Str(k)) = args.get("op_key")
            && !k.is_empty()
        {
            return (args, How::Agent);
        }
        self.pending();
        let want = pyjson::canonical(&without_key(&args));
        let same = self
            .kept
            .iter()
            .find(|k| k.op == *name && pyjson::canonical(&without_key(&k.args)) == want)
            .map(|k| k.key.clone());
        if let Some(key) = same {
            args.set("op_key", pyjson::s(&key));
            return (args, How::Kept);
        }
        if let Some(op) = name.as_text()
            && surface().content_keyed.contains(&op)
        {
            let key = derived_key(&self.execution, &op, &args);
            args.set("op_key", pyjson::s(&key));
            return (args, How::Derived);
        }
        args.set("op_key", pyjson::s(&uuid4()));
        (args, How::Fresh)
    }

    /// `call_kept`.
    fn call_kept(&mut self, name: &V, args: &V) -> Result<(V, Option<Vec<u8>>), Failure> {
        if !Self::is_write(name) {
            self.flush(None);
            return self.over_for(name, args);
        }
        if !args.is_dict() {
            // `dict(args)`, as `write_key` takes them, says what Python says of each.
            return Err(match args {
                V::Str(_) | V::List(_) => Failure::Other {
                    class: "ValueError",
                    words: "dictionary update sequence element #0 has length 1; 2 is required"
                        .into(),
                },
                V::Int(_) => Failure::Other {
                    class: "TypeError",
                    words: "'int' object is not iterable".into(),
                },
                V::Float(_) => Failure::Other {
                    class: "TypeError",
                    words: "'float' object is not iterable".into(),
                },
                _ => Failure::Other {
                    class: "TypeError",
                    words: "'bool' object is not iterable".into(),
                },
            });
        }
        let (args, how) = self.write_key(name, args);
        let key = args.get("op_key").and_then(V::as_text).unwrap_or_default();
        if !self.kept.iter().any(|k| k.key == key) {
            self.kept.push(Kept {
                key: key.clone(),
                op: name.clone(),
                args: args.clone(),
                at: now(),
            });
        }
        self.flush(Some(&key));
        match self.over_for(name, &args) {
            Err(failure) if !failure.lost() => {
                self.ack(&key);
                Err(failure)
            }
            Err(failure) => Err(Failure::Owner {
                words: format!(
                    "{} KEPT BY THIS RUN'S MENTIS BRIDGE under op_key {key}: it is sent again, \
                     with the same key, before your next call, and Mentis records it once however \
                     often it arrives. Sending the same call again yourself is the same write and \
                     is recorded once too; do not reword it to repeat it.",
                    failure.words()
                ),
                status: match failure {
                    Failure::Owner { status, .. } => status,
                    _ => None,
                },
                lost: true,
            }),
            Ok((mut value, data)) => {
                self.ack(&key);
                if matches!(how, How::Kept | How::Derived)
                    && value.is_dict()
                    && value.get("replayed") == Some(&V::Bool(true))
                {
                    value.set("replayed_why", pyjson::s(&surface().replayed_why));
                }
                Ok((value, data))
            }
        }
    }

    fn with_notices(&mut self, mut content: Vec<V>) -> V {
        for n in self.notices.drain(..) {
            content.push(text_block(&n));
        }
        V::List(content)
    }

    /// The answer to one JSON-RPC line, or `None` for none.
    pub fn answer(&mut self, line: &str) -> Option<String> {
        let line = py_strip(line);
        if line.is_empty() {
            return None;
        }
        let req = pyjson::loads(line)?;
        if !req.is_dict() {
            return None;
        }
        let rid = req.get("id").cloned().unwrap_or(V::Null);
        let method = req.get("method").cloned().unwrap_or(V::Null);
        let reply = |key: &str, value: V| {
            pyjson::dumps(&V::Dict(vec![
                (u("jsonrpc"), pyjson::s("2.0")),
                (u("id"), rid.clone()),
                (u(key), value),
            ]))
        };
        let s = surface();
        match method.as_text().as_deref() {
            Some("initialize") => Some(reply(
                "result",
                V::Dict(vec![
                    (u("protocolVersion"), s.protocol.clone()),
                    (
                        u("capabilities"),
                        V::Dict(vec![(u("tools"), V::Dict(Vec::new()))]),
                    ),
                    (u("serverInfo"), s.server_info.clone()),
                ]),
            )),
            Some("notifications/initialized") => None,
            Some("tools/list") => Some(reply(
                "result",
                V::Dict(vec![(u("tools"), V::List(self.offered.clone()))]),
            )),
            Some("tools/call") => {
                let params = match req.get("params") {
                    Some(p) if p.truthy() => p.clone(),
                    _ => V::Dict(Vec::new()),
                };
                let name = params.get("name").cloned().unwrap_or(V::Null);
                let args = match params.get("arguments") {
                    Some(a) if a.truthy() => a.clone(),
                    _ => V::Dict(Vec::new()),
                };
                let result = if !params.is_dict() {
                    Err(Failure::Other {
                        class: "AttributeError",
                        words: "params is not an object".into(),
                    })
                } else {
                    self.call_kept(&name, &args)
                };
                let result = result.and_then(|(value, data)| self.content(value, data));
                Some(reply(
                    "result",
                    match result {
                        Ok(content) => V::Dict(vec![(u("content"), self.with_notices(content))]),
                        Err(failure) => {
                            let content = vec![text_block(&failure.render())];
                            V::Dict(vec![
                                (u("isError"), V::Bool(true)),
                                (u("content"), self.with_notices(content)),
                            ])
                        }
                    },
                ))
            }
            _ if rid != V::Null => Some(reply(
                "error",
                V::Dict(vec![
                    (u("code"), V::Int("-32601".into())),
                    (
                        u("message"),
                        pyjson::s(&format!("no method {}", pyjson::py_repr(&method))),
                    ),
                ]),
            )),
            _ => None,
        }
    }

    /// A result's content blocks, as `serve` builds them.
    fn content(&self, value: V, data: Option<Vec<u8>>) -> Result<Vec<V>, Failure> {
        let Some(data) = data else {
            return Ok(vec![text_block(&pyjson::dumps_indent1(&value))]);
        };
        let mut content = vec![text_block(&pyjson::dumps_indent1(&value))];
        let view = value.get("view").and_then(V::as_text);
        match view.as_deref() {
            Some("image") => content.push(V::Dict(vec![
                (u("type"), pyjson::s("image")),
                (
                    u("mimeType"),
                    value.get("served_as").cloned().unwrap_or(V::Null),
                ),
                (u("data"), pyjson::s(&files::b64encode(&data))),
            ])),
            Some("text" | "markdown" | "html") => {
                let text = String::from_utf8(data).map_err(|_| Failure::Other {
                    class: "UnicodeDecodeError",
                    words: "'utf-8' codec can't decode the artifact's bytes".into(),
                })?;
                content.push(text_block(&text));
            }
            _ => {}
        }
        Ok(content)
    }
}

fn u(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn text_block(text: &str) -> V {
    V::Dict(vec![
        (u("type"), pyjson::s("text")),
        (u("text"), pyjson::s(text)),
    ])
}

/// `str.strip()`: what Python calls whitespace, which includes the four separators.
fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Serve MCP over stdio until stdin ends. Lines end as Python's text-mode stdout ends them.
pub fn serve(config: Config) -> io::Result<()> {
    let mut bridge = Bridge::new(config).map_err(io::Error::other)?;
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&raw);
        if let Some(out) = bridge.answer(&line) {
            let mut o = stdout.lock();
            o.write_all(out.as_bytes())?;
            o.write_all(end.as_bytes())?;
            o.flush()?;
        }
    }
}

pub fn main_with(argv: &[String]) -> i32 {
    match parse_args(argv) {
        Ok(config) => match serve(config) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("mentis-mcp: {e}");
                1
            }
        },
        Err(words) => {
            eprintln!("mentis-mcp: {words}");
            2
        }
    }
}
