//! Tiny deterministic ACP runtime for the separately transferred offline acceptance package.
//!
//! This is test instrumentation, not part of the Mentis core or application package.  The runtime
//! package pairs this executable with the real MARS binary and declares it as `mentis-test` through
//! MARS's public `backends.json` boundary.

use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const ANSWER: &str = "offline local runtime answer\n\n```outcome\nresult: met\nsummary: offline local execution completed\nevidence:\n- real MARS launched the separately transferred mentis-test ACP runtime\n```";

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn value_after(line: &str, key: &str) -> Option<String> {
    let at = line.find(key)? + key.len();
    let rest = line[at..].trim_start();
    if let Some(rest) = rest.strip_prefix('"') {
        let mut escaped = false;
        let mut value = String::new();
        for ch in rest.chars() {
            if escaped {
                value.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Some(json_string(&value));
            } else {
                value.push(ch);
            }
        }
        None
    } else {
        Some(rest.split([',', '}']).next()?.trim().to_owned())
    }
}

fn send(out: &Arc<Mutex<io::Stdout>>, line: String) {
    let mut out = out.lock().expect("stdout lock");
    writeln!(out, "{line}").expect("write ACP response");
    out.flush().expect("flush ACP response");
}

fn response(out: &Arc<Mutex<io::Stdout>>, id: &str, result: &str) {
    send(out, format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#));
}

fn update(out: &Arc<Mutex<io::Stdout>>, session: &str, text: &str) {
    send(
        out,
        format!(
            r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":{session},"update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":{}}}}}}}}}"#,
            json_string(text)
        ),
    );
}

fn main() {
    let out = Arc::new(Mutex::new(io::stdout()));
    let cancelled = Arc::new(AtomicBool::new(false));
    for line in io::stdin().lock().lines() {
        let line = line.expect("read ACP request");
        if line.contains(r#""method":"initialize""#) {
            let id = value_after(&line, r#""id":"#).expect("initialize id");
            response(
                &out,
                &id,
                r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":false,"promptCapabilities":{"image":false,"audio":false,"embeddedContext":false},"mcpCapabilities":{"http":false,"sse":false},"sessionCapabilities":{"close":{}}},"agentInfo":{"name":"mentis-test","version":"1.0"}}"#,
            );
        } else if line.contains(r#""method":"session/new""#) {
            let id = value_after(&line, r#""id":"#).expect("session/new id");
            cancelled.store(false, Ordering::SeqCst);
            response(&out, &id, r#"{"sessionId":"offline-mentis-test"}"#);
        } else if line.contains(r#""method":"session/prompt""#) {
            let id = value_after(&line, r#""id":"#).expect("session/prompt id");
            let session = value_after(&line, r#""sessionId":"#)
                .unwrap_or_else(|| json_string("offline-mentis-test"));
            let out = out.clone();
            let cancelled = cancelled.clone();
            let held = line.contains("OFFLINE_OWNER_STOP_HOLD");
            thread::spawn(move || {
                if held {
                    update(&out, &session, "offline mentis-test waiting for owner stop");
                    while !cancelled.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(20));
                    }
                    response(&out, &id, r#"{"stopReason":"cancelled"}"#);
                } else {
                    update(&out, &session, ANSWER);
                    response(&out, &id, r#"{"stopReason":"end_turn"}"#);
                }
            });
        } else if line.contains(r#""method":"session/cancel""#) {
            cancelled.store(true, Ordering::SeqCst);
        } else if line.contains(r#""method":"session/close""#) {
            cancelled.store(true, Ordering::SeqCst);
            if let Some(id) = value_after(&line, r#""id":"#) {
                response(&out, &id, "{}");
            }
        } else if let Some(id) = value_after(&line, r#""id":"#) {
            send(
                &out,
                format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"method not found"}}}}"#),
            );
        }
    }
}
