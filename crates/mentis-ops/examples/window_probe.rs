//! MEASUREMENT ONLY: the Conversation window read against a Brain, read-only, the way the front
//! reads it (`mentis-record`'s read-only, `query_only` connections, and the held files only read).
//! Prints, per Conversation and form, the statements run, the answer's bytes and the time (the read
//! and its finishing step), cold (first) and warm (median of 5), and why each pending Turn is pending.
//! The focused form is the Conversation's Topic with the most Turns, if it has one.
//!
//!     cargo run --release -p mentis-ops --example window_probe -- <brain dir> <cid>[,<cid>...]

use std::time::{Duration, Instant};

use mentis_ops::ReadOp;
use mentis_ops::ReadRequest;
use mentis_ops::conversation_window::{ConversationWindow, ConversationWindowArgs, Mode};
use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};

struct Once {
    statements: u32,
    bytes: usize,
    elapsed: Duration,
    views: usize,
    pending: usize,
    why: Vec<(String, &'static str)>,
    json: serde_json::Value,
}

fn once(
    brain: &dyn RecordReader,
    window: &Window,
    cid: &str,
    mode: Mode,
    topic: Option<String>,
) -> Once {
    let started = Instant::now();
    let (mut read, statements) = {
        let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
        let before = scope.statements();
        let read = ConversationWindow
            .read(
                scope.as_mut(),
                &ReadRequest {
                    args: ConversationWindowArgs {
                        conversation: cid.to_owned(),
                        mode,
                        size: 20,
                        replies: 20,
                        topic,
                    },
                    cursor: None,
                    limit: None,
                    deadline: Instant::now() + Duration::from_secs(60),
                },
            )
            .unwrap();
        (read, scope.statements() - before)
    };
    let (row, why) = read.rows.pop().unwrap().0.finish_explained(window);
    let text = row.dumps();
    let elapsed = started.elapsed();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let n = |k: &str| json[k].as_array().map_or(0, Vec::len);
    Once {
        statements,
        bytes: text.len(),
        elapsed,
        views: n("turns"),
        pending: n("pending"),
        why,
        json,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = std::path::Path::new(&args[1]);
    let brain = Brain::open(root).unwrap();
    let window = Window::new(root, root);
    for cid in args[2].split(',') {
        let mut forms: Vec<(String, Mode, Option<String>)> =
            vec![("recent".into(), Mode::Recent, None)];
        let mut at = 0;
        while at < forms.len() {
            let (name, mode, topic) = forms[at].clone();
            at += 1;
            let cold = once(&brain, &window, cid, mode.clone(), topic.clone());
            let mut warm: Vec<Once> = (0..5)
                .map(|_| once(&brain, &window, cid, mode.clone(), topic.clone()))
                .collect();
            warm.sort_by_key(|w| w.elapsed);
            let w = &warm[2];
            println!(
                "{cid} {name}: statements {} bytes {} views {} pending {} cold {:.1} ms warm {:.1} ms",
                cold.statements,
                cold.bytes,
                cold.views,
                cold.pending,
                cold.elapsed.as_secs_f64() * 1e3,
                w.elapsed.as_secs_f64() * 1e3
            );
            for (id, why) in &cold.why {
                println!("    pending {id}: {why}");
            }
            if name == "recent"
                && let Some(topic) = cold.json["topics"]
                    .as_array()
                    .and_then(|t| t.iter().max_by_key(|t| t["turns"].as_u64()))
            {
                let id = topic["id"].as_str().unwrap().to_owned();
                forms.push((
                    format!("topic {id} ({} Turns)", topic["turns"]),
                    Mode::Recent,
                    Some(id),
                ));
            }
        }
    }
}
