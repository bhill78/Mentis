//! One operation over `POST /api/worker`: `worker._over`, and what it raises, case for case.
//!
//! The door is the one authority. Nothing here decides what may be asked: the request carries the
//! run's opaque grant and the door admits or refuses it. What this file owns is telling the agent
//! the truth about the wire: an answer, a refusal (403, an answer from an owner that is there), a
//! failure the owner reported, or one of the three "lost" outcomes -- never sent, sent and not
//! answered in time, or cut -- each in the Python bridge's own words, because agents' prompts and
//! the outbox act on them.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::pyjson::{self, V};

/// A release preflight may legitimately include a cold build. The server does not start the
/// deploy until that preflight has answered, so this one operation must keep waiting for the
/// server's definite started/refused answer instead of turning the ordinary 30 s agent-door
/// patience into an OwnerError with an unknown result.
const RELEASE_ANSWER_TIMEOUT: Duration = Duration::from_secs(60 * 60);

fn answer_timeout(operation: &str, ordinary: Duration) -> Duration {
    if operation == "initiate_release" {
        ordinary.max(RELEASE_ANSWER_TIMEOUT)
    } else {
        ordinary
    }
}

/// What `_over` raises, by Python class name.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// `NotPermitted(said, **fields)`: a refusal, an answer.
    NotPermitted {
        said: String,
        fields: Option<Fields>,
    },
    /// `OwnerError(words, status, lost)`.
    Owner {
        words: String,
        status: Option<u16>,
        lost: bool,
    },
    /// `NoOwner(words)`: nobody is answering, or the owner said only `{"error": ...}`.
    NoOwner(String),
    /// Anything else, by its Python class name and words.
    Other { class: &'static str, words: String },
}

/// A structured refusal's fields (`mentis.refusal`), as `from_wire` keeps them.
#[derive(Clone, Debug, PartialEq)]
pub struct Fields {
    pub op: Option<String>,
    pub boundary: String,
    pub why: Option<String>,
    pub recovery: Vec<String>,
    pub who: Option<String>,
}

const BOUNDARIES: [&str; 8] = [
    "lineage",
    "scope",
    "coordination",
    "governance",
    "place",
    "ownership",
    "validation",
    "resource",
];

impl Failure {
    /// `str(exc)`.
    pub fn words(&self) -> String {
        match self {
            Failure::NotPermitted { said, .. } => said.clone(),
            Failure::Owner { words, .. } => words.clone(),
            Failure::NoOwner(words) => words.clone(),
            Failure::Other { words, .. } => words.clone(),
        }
    }

    pub fn class(&self) -> &'static str {
        match self {
            Failure::NotPermitted { .. } => "NotPermitted",
            Failure::Owner { .. } => "OwnerError",
            Failure::NoOwner(_) => "NoOwner",
            Failure::Other { class, .. } => class,
        }
    }

    /// `refusal.render(exc)`.
    pub fn render(&self) -> String {
        let text = format!("{}: {}", self.class(), self.words());
        let Failure::NotPermitted {
            fields: Some(f), ..
        } = self
        else {
            return text;
        };
        let mut lines = vec![
            text,
            String::new(),
            format!("refused: {}", f.op.as_deref().unwrap_or("(this call)")),
            format!("boundary: {}", f.boundary),
        ];
        if let Some(why) = f.why.as_deref().filter(|w| !w.is_empty()) {
            lines.push(format!("why: {why}"));
        }
        for r in &f.recovery {
            lines.push(format!("recovery: {r}"));
        }
        if let Some(who) = f.who.as_deref().filter(|w| !w.is_empty()) {
            lines.push(format!("who can lift it: {who}"));
        }
        lines.join("\n")
    }

    /// `worker._answer_lost`: no answer, so the outbox keeps the call. By status and transport only.
    pub fn lost(&self) -> bool {
        match self {
            Failure::NotPermitted { .. } => false,
            Failure::Owner { lost, status, .. } => *lost || status.is_none_or(|s| s >= 500),
            _ => true,
        }
    }
}

/// `refusal.from_wire(payload)`.
pub fn from_wire(payload: &V) -> Option<Fields> {
    let got = payload.get("refusal")?;
    if !got.is_dict() {
        return None;
    }
    let boundary = got.get("boundary")?.as_text()?;
    if !BOUNDARIES.contains(&boundary.as_str()) {
        return None;
    }
    let text = |k: &str| match got.get(k) {
        Some(V::Str(u)) => Some(String::from_utf16_lossy(u)),
        _ => None,
    };
    let recovery = match got.get("recovery") {
        Some(V::List(items)) => items.iter().map(pyjson::py_str).collect(),
        _ => Vec::new(),
    };
    Some(Fields {
        op: text("op"),
        boundary,
        why: text("why"),
        recovery,
        who: text("who"),
    })
}

/// Where the door is: `via` as given, and the address it names.
pub struct Door {
    pub via: String,
    host: String,
    port: u16,
    pub timeout: Duration,
    pub header: String,
}

impl Door {
    /// `via` is `http://host:port` (any path after it is the door's, as `via.rstrip("/")` keeps it).
    pub fn new(via: &str, timeout: Duration, header: &str) -> Result<Door, String> {
        let rest = via
            .strip_prefix("http://")
            .ok_or_else(|| format!("--via must be an http:// address, not {via:?}"))?;
        let authority = rest.split('/').next().unwrap_or("");
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (
                h.to_owned(),
                p.parse::<u16>()
                    .map_err(|_| format!("--via names no port: {via:?}"))?,
            ),
            None => (authority.to_owned(), 80),
        };
        Ok(Door {
            via: via.to_owned(),
            host: host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
            port,
            timeout,
            header: header.to_owned(),
        })
    }

    fn base(&self) -> &str {
        self.via.trim_end_matches('/')
    }

    /// The path part of `via`, so `via.rstrip("/") + route` is what is asked.
    fn path(&self, route: &str) -> String {
        let after = self.base().strip_prefix("http://").unwrap_or("");
        match after.find('/') {
            Some(at) => format!("{}{route}", &after[at..]),
            None => route.to_owned(),
        }
    }

    fn host_header(&self) -> String {
        let after = self.base().strip_prefix("http://").unwrap_or("");
        after.split('/').next().unwrap_or("").to_owned()
    }

    /// `_over(via, record, name, args, capability)`.
    pub fn over(
        &self,
        record: &str,
        name: &V,
        args: &V,
        capability: Option<&str>,
    ) -> Result<V, Failure> {
        let op_name = pyjson::py_str(name);
        let body = pyjson::dumps(&V::Dict(vec![
            (u("corpus"), pyjson::s(record)),
            (u("op"), name.clone()),
            (u("args"), args.clone()),
        ]));
        let ordinary_secs = trim_g(self.timeout.as_secs_f64());
        let answer_timeout = answer_timeout(&op_name, self.timeout);
        let answer_secs = trim_g(answer_timeout.as_secs_f64());
        let via = &self.via;
        // Connecting and sending: what urllib wraps in URLError.
        let mut stream = match self.connect() {
            Ok(s) => s,
            Err(e)
                if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock =>
            {
                return Err(did_not_take(via, &op_name, &ordinary_secs));
            }
            Err(e) => {
                return Err(Failure::NoOwner(format!(
                    "no Mentis is answering at {via} for corpus {}: <urlopen error {}>. The record \
                     can only be read by the process that owns it, so there is no answer to give \
                     and nothing else to try.",
                    pyjson::repr(record),
                    os_words(&e)
                )));
            }
        };
        let head = format!(
            "POST {} HTTP/1.1\r\nAccept-Encoding: identity\r\nContent-Length: {}\r\nHost: {}\r\n\
             User-Agent: mentis-mcp/1\r\nContent-Type: application/json\r\n{}: {}\r\n\
             Connection: close\r\n\r\n",
            self.path("/api/worker"),
            body.len(),
            self.host_header(),
            self.header,
            capability.unwrap_or("")
        );
        let mut request = head.into_bytes();
        request.extend_from_slice(body.as_bytes());
        if let Err(e) = stream.write_all(&request).and_then(|_| stream.flush()) {
            if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock {
                return Err(did_not_take(via, &op_name, &ordinary_secs));
            }
            return Err(Failure::NoOwner(format!(
                "no Mentis is answering at {via} for corpus {}: <urlopen error {}>. The record can \
                 only be read by the process that owns it, so there is no answer to give and \
                 nothing else to try.",
                pyjson::repr(record),
                os_words(&e)
            )));
        }
        // Waiting for the answer: past here the whole request was sent.
        if let Err(e) = stream.set_read_timeout(Some(answer_timeout)) {
            return Err(Failure::NoOwner(format!(
                "no Mentis is answering at {via} for corpus {}: <urlopen error {}>",
                pyjson::repr(record),
                os_words(&e)
            )));
        }
        let reply = match read_reply(&mut stream) {
            Ok(r) => r,
            Err(Cut::TimedOut) => {
                return Err(Failure::Owner {
                    words: format!(
                        "Mentis at {via} did not answer {} within {answer_secs} s. It may still have done \
                         it: do not report it as not done. Check the record, or call it again if it \
                         is safe to repeat.",
                        pyjson::repr(&op_name)
                    ),
                    status: None,
                    lost: true,
                });
            }
            Err(Cut::Unknown) => return Err(result_unknown(via, &op_name)),
            Err(Cut::BadStatus(line)) => {
                return Err(Failure::Other {
                    class: "BadStatusLine",
                    words: pyjson::repr(&line),
                });
            }
        };
        if (200..300).contains(&reply.status) {
            if reply.data.is_empty() && !reply.framed {
                return Err(result_unknown(via, &op_name));
            }
            let Ok(text) = std::str::from_utf8(&reply.data) else {
                return Err(Failure::Other {
                    class: "UnicodeDecodeError",
                    words: "'utf-8' codec can't decode the answer".into(),
                });
            };
            let Some(payload) = pyjson::loads(text) else {
                return Err(Failure::Other {
                    class: "JSONDecodeError",
                    words: "the answer is not JSON".into(),
                });
            };
            if let V::Dict(items) = &payload
                && items.len() == 1
                && items[0].0 == u("error")
            {
                return Err(Failure::NoOwner(pyjson::py_str(&items[0].1)));
            }
            return Ok(payload);
        }
        if reply.data.is_empty() && !reply.framed {
            return Err(result_unknown(via, &op_name));
        }
        let whole = String::from_utf8_lossy(&reply.data).into_owned();
        let detail: String = whole.chars().take(1200).collect();
        let said = match pyjson::loads(&detail) {
            Some(V::Dict(items)) => match items.iter().find(|(k, _)| *k == u("error")) {
                Some((_, v)) if v.truthy() => pyjson::py_str(v),
                _ => detail.clone(),
            },
            _ => detail.clone(),
        };
        if reply.status == 403 {
            let fields = pyjson::loads(&whole).and_then(|p| from_wire(&p));
            return Err(Failure::NotPermitted { said, fields });
        }
        Err(Failure::Owner {
            words: format!("Mentis at {via} could not answer this: {said}"),
            status: Some(reply.status),
            lost: reply.status >= 500,
        })
    }

    /// `_session_post`: JSON in, JSON out, for `/api/worker/session` and its `/end`.
    pub fn session_post(&self, route: &str, body: &V) -> Result<V, Failure> {
        let via = &self.via;
        let text = pyjson::dumps(body);
        let no_owner = |e: &io::Error| {
            Failure::NoOwner(format!(
                "no Mentis is answering at {via}: <urlopen error {}>",
                os_words(e)
            ))
        };
        let mut stream = self.connect().map_err(|e| no_owner(&e))?;
        let head = format!(
            "POST {} HTTP/1.1\r\nAccept-Encoding: identity\r\nContent-Length: {}\r\nHost: {}\r\n\
             User-Agent: mentis-mcp/1\r\nContent-Type: application/json\r\nX-Mentis-Client: 1\r\n\
             Connection: close\r\n\r\n",
            self.path(route),
            text.len(),
            self.host_header(),
        );
        let mut request = head.into_bytes();
        request.extend_from_slice(text.as_bytes());
        stream.write_all(&request).map_err(|e| no_owner(&e))?;
        let reply = read_reply(&mut stream)
            .map_err(|_| Failure::NoOwner(format!("no Mentis is answering at {via}")))?;
        if !(200..300).contains(&reply.status) {
            let detail: String = String::from_utf8_lossy(&reply.data)
                .chars()
                .take(1200)
                .collect();
            return Err(Failure::Owner {
                words: format!("Mentis at {via} gave this session no grant: {detail}"),
                status: Some(reply.status),
                lost: reply.status >= 500,
            });
        }
        let text = String::from_utf8_lossy(&reply.data).into_owned();
        pyjson::loads(&text).ok_or_else(|| Failure::Other {
            class: "JSONDecodeError",
            words: "the answer is not JSON".into(),
        })
    }

    fn connect(&self) -> io::Result<TcpStream> {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
        for addr in (self.host.as_str(), self.port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&addr, self.timeout) {
                Ok(s) => {
                    s.set_read_timeout(Some(self.timeout))?;
                    s.set_write_timeout(Some(self.timeout))?;
                    let _ = s.set_nodelay(true);
                    return Ok(s);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn a_release_waits_for_the_servers_definite_preflight_answer() {
        assert_eq!(
            answer_timeout("initiate_release", Duration::from_secs(30)),
            RELEASE_ANSWER_TIMEOUT
        );
        assert_eq!(
            answer_timeout("respond", Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }
}

fn u(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `f"{ASK_TIMEOUT_S:g}"`.
fn trim_g(secs: f64) -> String {
    if secs.fract() == 0.0 {
        format!("{}", secs as i64)
    } else {
        format!("{secs}")
    }
}

fn did_not_take(via: &str, op: &str, secs: &str) -> Failure {
    Failure::Owner {
        words: format!(
            "Mentis at {via} did not take {} within {secs} s: the connection or the sending of the \
             request timed out, so it never received it and NOTHING WAS DONE. Call it again.",
            pyjson::repr(op)
        ),
        status: None,
        lost: true,
    }
}

/// `worker._result_unknown`. The words are frozen in `tests/front/restart_messages.json`.
pub fn result_unknown(via: &str, op: &str) -> Failure {
    Failure::Owner {
        words: format!(
            "Mentis at {via} stopped before answering {}: the request was sent, so the result is \
             unknown. It may still have done it: do not report it as not done. Check the record, or \
             call it again if it is safe to repeat.",
            pyjson::repr(op)
        ),
        status: None,
        lost: true,
    }
}

/// An `OSError`'s words as Python prints them: `[Errno 111] Connection refused`, or on Windows
/// `[WinError 10061] No connection could be made ...` with the trailing period Python strips.
fn os_words(e: &io::Error) -> String {
    let full = e.to_string();
    let words = match full.rfind(" (os error ") {
        Some(at) => &full[..at],
        None => full.as_str(),
    };
    let words = words.trim_end_matches(|c: char| c.is_whitespace() || c == '.');
    match e.raw_os_error() {
        Some(n) if cfg!(windows) => format!("[WinError {n}] {words}"),
        Some(n) => format!("[Errno {n}] {words}"),
        None => words.to_owned(),
    }
}

struct Reply {
    status: u16,
    data: Vec<u8>,
    /// Whether the head said how long its body is (`Content-Length` or chunked).
    framed: bool,
}

enum Cut {
    TimedOut,
    Unknown,
    BadStatus(String),
}

fn timed_out(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// The reply as `http.client` reads it: a status line, a head, a body framed by its length, chunked,
/// or to the end. A head with no end, a body shorter than it said, or a reset, is a cut.
fn read_reply(stream: &mut TcpStream) -> Result<Reply, Cut> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let head_end = loop {
        if let Some(at) = find(&buf, b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                // The end of the stream inside the head. http.client takes it for the end of the
                // headers when a status line was whole; with no whole status line it is a cut.
                return match find(&buf, b"\n") {
                    None => Err(Cut::Unknown),
                    Some(_) => continue_head(buf),
                };
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if timed_out(&e) => return Err(Cut::TimedOut),
            Err(_) => return Err(Cut::Unknown),
        }
    };
    let (status, length, chunked) = parse_head(&buf[..head_end])?;
    let mut data = buf[head_end..].to_vec();
    if chunked {
        loop {
            match dechunk(&data) {
                Some(body) => {
                    return Ok(Reply {
                        status,
                        data: body,
                        framed: true,
                    });
                }
                None => match stream.read(&mut chunk) {
                    Ok(0) => return Err(Cut::Unknown),
                    Ok(n) => data.extend_from_slice(&chunk[..n]),
                    Err(e) if timed_out(&e) => return Err(Cut::TimedOut),
                    Err(_) => return Err(Cut::Unknown),
                },
            }
        }
    }
    match length {
        Some(want) => {
            while data.len() < want {
                match stream.read(&mut chunk) {
                    Ok(0) => return Err(Cut::Unknown),
                    Ok(n) => data.extend_from_slice(&chunk[..n]),
                    Err(e) if timed_out(&e) => return Err(Cut::TimedOut),
                    Err(_) => return Err(Cut::Unknown),
                }
            }
            data.truncate(want);
            Ok(Reply {
                status,
                data,
                framed: true,
            })
        }
        None => {
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => data.extend_from_slice(&chunk[..n]),
                    Err(e) if timed_out(&e) => return Err(Cut::TimedOut),
                    Err(_) => return Err(Cut::Unknown),
                }
            }
            Ok(Reply {
                status,
                data,
                framed: false,
            })
        }
    }
}

/// A head the stream ended in: answered as http.client answers it, with no body.
fn continue_head(buf: Vec<u8>) -> Result<Reply, Cut> {
    let end = find(&buf, b"\r\n\r\n").map_or(buf.len(), |at| at + 4);
    let (status, length, chunked) = parse_head(&buf[..end])?;
    // A head that said a body follows, and the stream ended: `IncompleteRead`.
    if chunked || length.is_some_and(|n| n > 0) {
        return Err(Cut::Unknown);
    }
    Ok(Reply {
        status,
        data: Vec::new(),
        framed: length.is_some() || chunked,
    })
}

fn parse_head(head: &[u8]) -> Result<(u16, Option<usize>, bool), Cut> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let status = parts.next().and_then(|s| s.parse::<u16>().ok());
    let (true, Some(status)) = (version.starts_with("HTTP/"), status) else {
        return Err(Cut::BadStatus(format!("{status_line}\n")));
    };
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                length = v.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    if chunked {
        length = None;
    }
    Ok((status, length, chunked))
}

fn dechunk(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let line_end = find(&data[at..], b"\r\n")? + at;
        let size_text = String::from_utf8_lossy(&data[at..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        at = line_end + 2;
        if size == 0 {
            return Some(out);
        }
        if data.len() < at + size + 2 {
            return None;
        }
        out.extend_from_slice(&data[at..at + size]);
        at += size + 2;
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
