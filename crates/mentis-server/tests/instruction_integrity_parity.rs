//! INSTRUCTION INTEGRITY, TWIN BY TWIN: what a run is told it carries (`task_record`), where a
//! continuation points it (`request_pointer`), how a prompt past its window is marked
//! (`fit_prompt`), the served-before-maximum window (`served_context` / `context_window`), and the
//! post door's receipt (`received_of`) -- each computed by the Rust twin and by the Python twin
//! (`mentis.web.continuity`, `mentis.web.dispatch`, `mentis.fluid.commands`, through the parity
//! oracle) over the same inputs: non-ASCII words, CRLF, emoji, a lone surrogate's replacement, and
//! a known context window, served and not.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson::Py;
use mentis_server::agent_post::received_of;
use mentis_server::mars::production::{context_window, served_context};
use mentis_server::mars::prompt::{fit_prompt, model_sent_to, request_pointer, task_record};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

const SPLIT: &str = "\n\n---\n\n";

const PYTHON: &str = r#"
import json, sys
from mentis.web import continuity as C
from mentis.web import dispatch as D
from mentis.fluid import commands
cases = json.loads(sys.stdin.read())
out = []
class Svc:
    def __init__(self, backend, capacity):
        self.b, self.c = backend, capacity
    def _backend(self, runtime):
        return self.b
    def _capacity_answer(self, cached_only=False):
        return self.c, None
for c in cases:
    svc = Svc(c["backend"], c["capacity"])
    model = C.model_sent_to(c["detail"])
    served = D._served_context(svc, c["runtime"], model)
    window = (served, "served") if served else (D._context_window(svc, c["runtime"], model), "model")
    prompt, judged = C.fit_prompt(c["prompt"], window[0], model, c["turn"], C_SPLIT, window[1])
    out.append({
        "model": model,
        "task": C.task_record(c["work"], c["turn"], c["source"]),
        "pointer": C.request_pointer(c["turn"], c["work"]),
        "prompt": prompt, "judged": judged,
        "received": commands.received({"parts": [{"type": "text", "text": w} for w in c["parts"]]}),
    })
print(json.dumps(out))
"#;

fn py_json(value: &Py) -> Value {
    serde_json::from_str(&value.dumps()).unwrap()
}

#[test]
fn the_rust_and_python_twins_say_the_same_about_what_a_run_carries() {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let words = "## Your task\r\n\r\nDetermine whether adapting it — ünïcödé, 😀 and \"quotes\" —\r\nis worth it.\n";
    let long = format!("# Your task\n\n{}", words.repeat(400));
    let capacity = json!({"local": {"local": {"servers": [{"name": "ollama", "models": [
        {"id": "qwen2.5:7b", "contextLength": 32768, "contextLoaded": 4096}]}]}}});
    let backend = json!({"id": "local", "modelCatalogue": {"models": [
        {"id": "qwen2.5:7b", "contextWindow": 32768}, {"id": "big", "contextWindow": 1048576}]}});
    let cases = json!([
        // Served at 4K though the model's maximum is 32K: judged at 4K, marked.
        {"work": words, "turn": "ent-0123456789ab", "source": "request", "runtime": "local",
         "detail": {"requested_model": "qwen2.5:7b"}, "prompt": long, "backend": backend,
         "capacity": capacity, "parts": [words, "#Ops", "\u{fffd} tail"]},
        // The model's own window, large enough: judged, unchanged.
        {"work": words, "turn": "ent-0123456789ab", "source": "resumption", "runtime": "local",
         "detail": {"requested_model": "big", "selected_model": "big"}, "prompt": long,
         "backend": backend, "capacity": capacity, "parts": [words]},
        // No window known, no turn: nothing judged, no pointer.
        {"work": "\n\nplain\n", "turn": "", "source": "request", "runtime": "codex",
         "detail": {}, "prompt": "# Your task\n\nplain", "backend": {}, "capacity": {},
         "parts": []},
        // AN ALIAS ASKED FOR, resolved to another model: `default` has no window of its own and
        // `big`'s is large, so only judging the model it resolved to (qwen2.5:7b, served at 4K)
        // marks the prompt -- both twins must take the effective model first.
        {"work": words, "turn": "ent-0123456789ab", "source": "request", "runtime": "local",
         "detail": {"requested_model": "default", "selected_model": "big",
                    "effective_model": "qwen2.5:7b"},
         "prompt": long, "backend": backend, "capacity": capacity, "parts": [words]},
        // No effective model recorded: the selected one, never the alias asked for.
        {"work": words, "turn": "ent-0123456789ab", "source": "request", "runtime": "local",
         "detail": {"requested_model": "default", "selected_model": "qwen2.5:7b",
                    "effective_model": null},
         "prompt": long, "backend": backend, "capacity": capacity, "parts": [words]},
    ]);
    let python = PYTHON.replace("C_SPLIT", &format!("{SPLIT:?}"));
    let mut child = Command::new(exe)
        .args(["-c", &python])
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(cases.to_string().as_bytes())
            .unwrap();
    }
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let python: Vec<Value> = serde_json::from_slice(&done.stdout).unwrap();
    for (i, case) in cases.as_array().unwrap().iter().enumerate() {
        let text = |k: &str| case[k].as_str().unwrap_or("");
        let detail = Py::Dict(
            case["detail"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), Py::opt_str(v.as_str())))
                .collect(),
        );
        let chosen = model_sent_to(Some(&detail));
        let model = chosen.as_deref();
        let window = served_context(&case["capacity"], text("runtime"), model)
            .map(|served| (served, "served"))
            .or_else(|| context_window(&case["backend"], model).map(|most| (most, "model")));
        let mut prompt = text("prompt").to_owned();
        let judged = fit_prompt(&mut prompt, window, model, text("turn"));
        let parts: Vec<&str> = case["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let rust = json!({
            "model": model,
            "task": py_json(&task_record(text("work"), text("turn"), text("source"))),
            "pointer": request_pointer(text("turn"), text("work")),
            "prompt": prompt,
            "judged": judged.as_ref().map(py_json),
            "received": py_json(&received_of(parts.into_iter())),
        });
        assert_eq!(rust, python[i], "case {i}");
    }
    // What the cases are for, said once on the Rust side.
    assert_eq!(python[0]["judged"]["window_source"], "served");
    assert_eq!(python[0]["judged"]["fits"], false);
    assert!(
        python[0]["prompt"]
            .as_str()
            .unwrap()
            .starts_with("# Read this first")
    );
    assert_eq!(python[1]["judged"]["fits"], true);
    assert_eq!(python[2]["judged"], Value::Null);
    assert_eq!(python[2]["pointer"], Value::Null);
    for alias in [3, 4] {
        assert_eq!(python[alias]["model"], "qwen2.5:7b", "case {alias}: the model resolved to");
        assert_eq!(python[alias]["judged"]["window_source"], "served");
        assert_eq!(python[alias]["judged"]["fits"], false, "case {alias}: marked");
    }
}
