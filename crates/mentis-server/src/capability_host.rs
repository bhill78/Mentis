//! Optional capabilities outside the Rust core.
//!
//! `MENTIS_CAPABILITY_HOST` names a command.  It is invoked once per request,
//! receives one JSON document on stdin, writes one on stdout, and exits.  No
//! process is kept warm and absence of the command is ordinary unavailability.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value as Json;

pub const ENV: &str = "MENTIS_CAPABILITY_HOST";
pub const PDF_BYTES_MOST: usize = 25 * 1024 * 1024;
pub const SOURCE_REQUEST_BYTES_MOST: usize = 256 * 1024;
pub const ANSWER_BYTES_MOST: usize = 64 * 1024 * 1024;
pub const WITHIN: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq)]
pub enum Answer {
    Available(Json),
    Unavailable(String),
}

fn unavailable(why: impl Into<String>) -> Answer {
    Answer::Unavailable(why.into())
}

fn command() -> Result<Vec<String>, String> {
    let value = std::env::var(ENV).map_err(|_| "the optional capability host is not configured")?;
    let words = crate::mars::command_words(&value);
    if words.is_empty() {
        Err("the optional capability host command is empty".into())
    } else {
        Ok(words)
    }
}

/// Standard base64 with padding, as the host's strict decoder reads it.
pub(crate) fn base64(bytes: &[u8]) -> String {
    crate::front::activate::base64(bytes)
}

fn parse(bytes: &[u8], capability: &str) -> Answer {
    let Ok(value) = serde_json::from_slice::<Json>(bytes) else {
        return unavailable("the optional capability host did not answer with JSON");
    };
    let Some(object) = value.as_object() else {
        return unavailable("the optional capability host answer is not an object");
    };
    if object.get("version").and_then(Json::as_u64) != Some(1)
        || object.get("capability").and_then(Json::as_str) != Some(capability)
    {
        return unavailable("the optional capability host answered another protocol or capability");
    }
    match object.get("state").and_then(Json::as_str) {
        Some("available") if capability == "pdf-text" => {
            let status = object.get("status").and_then(Json::as_str);
            let text = object.get("text").and_then(Json::as_str);
            let map = object.get("map").and_then(Json::as_array);
            let identity = object.get("extractor_id").and_then(Json::as_str);
            let locator = object.get("locator_scheme").and_then(Json::as_str);
            if status.is_none_or(|s| {
                !matches!(s.split(':').next().unwrap_or(""), "ok" | "empty" | "failed")
            }) || text.is_none()
                || map.is_none()
                || identity.is_none_or(|id| !id.starts_with("pdf-text@"))
                || locator != Some("pdf-page/1")
            {
                unavailable("the optional PDF capability answer is malformed")
            } else {
                Answer::Available(value)
            }
        }
        Some("available") if capability == "source-web-survey" => {
            let connector = object.get("connector").and_then(Json::as_str);
            let outcome = object.get("outcome").and_then(Json::as_str);
            let valid = match outcome {
                Some("refused") => object.get("why").and_then(Json::as_str).is_some(),
                Some("survey") => {
                    object
                        .get("survey")
                        .and_then(Json::as_object)
                        .is_some_and(|survey| {
                            survey.get("observations").is_some_and(Json::is_array)
                                && survey.get("withheld").is_some_and(Json::is_object)
                                && survey.get("visible").is_some_and(Json::is_array)
                                && survey.get("refused").is_some_and(Json::is_array)
                                && survey.get("unexamined").is_some_and(Json::is_array)
                        })
                }
                _ => false,
            };
            if !matches!(connector, Some("web" | "rss-atom" | "web-search")) || !valid {
                unavailable("the optional web Source capability answer is malformed")
            } else {
                Answer::Available(value)
            }
        }
        Some("available") if capability == "source-web-check" => {
            let connector = object.get("connector").and_then(Json::as_str);
            let valid = match object.get("outcome").and_then(Json::as_str) {
                Some("refused") => {
                    object.get("why").and_then(Json::as_str).is_some()
                        && matches!(
                            object.get("stage").and_then(Json::as_str),
                            Some("fields" | "connector")
                        )
                }
                Some("checked") => object
                    .get("options")
                    .is_some_and(|options| options.is_null() || options.is_object()),
                _ => false,
            };
            if !matches!(connector, Some("web" | "rss-atom" | "web-search")) || !valid {
                unavailable("the optional web Source check answer is malformed")
            } else {
                Answer::Available(value)
            }
        }
        Some("available") if capability == "source-local-survey" => {
            let connector = object.get("connector").and_then(Json::as_str);
            let outcome = object.get("outcome").and_then(Json::as_str);
            let valid = match outcome {
                Some("refused") => object.get("why").and_then(Json::as_str).is_some(),
                Some("survey") => {
                    object.get("root").and_then(Json::as_str).is_some()
                        && object
                            .get("survey")
                            .and_then(Json::as_object)
                            .is_some_and(|survey| {
                                survey.get("observations").is_some_and(Json::is_array)
                                    && survey.get("withheld").is_some_and(Json::is_object)
                                    && survey.get("visible").is_some_and(Json::is_array)
                                    && survey.get("refused").is_some_and(Json::is_array)
                                    && survey.get("unexamined").is_some_and(Json::is_array)
                                    && survey.get("metadata").is_some_and(Json::is_object)
                            })
                }
                _ => false,
            };
            if !matches!(connector, Some("git" | "sqlite")) || !valid {
                unavailable("the optional local Source capability answer is malformed")
            } else {
                Answer::Available(value)
            }
        }
        Some("available") if capability == "source-git-check" => {
            match object.get("outcome").and_then(Json::as_str) {
                Some("refused") if object.get("why").and_then(Json::as_str).is_some() => {
                    Answer::Available(value)
                }
                Some("checked")
                    if object.get("root").and_then(Json::as_str).is_some()
                        && object.get("requirements").is_some_and(Json::is_object) =>
                {
                    Answer::Available(value)
                }
                _ => unavailable("the optional Git check answer is malformed"),
            }
        }
        Some("unavailable") => unavailable(
            object
                .get("why")
                .and_then(Json::as_str)
                .unwrap_or("the optional capability is unavailable"),
        ),
        _ => unavailable("the optional capability host answer has no valid state"),
    }
}

/// Ask for PDF text.  Failure of the host, its protocol, or its optional
/// dependency never becomes failure of the core.
pub fn pdf_text(data: &[u8]) -> Answer {
    if data.len() > PDF_BYTES_MOST {
        return unavailable(format!(
            "PDF input is over the {PDF_BYTES_MOST} byte capability limit"
        ));
    }
    let words = match command() {
        Ok(words) => words,
        Err(why) => return unavailable(why),
    };
    pdf_text_with(&words, data)
}

/// Ask the optional host to acquire one bounded public-web Source scope. The
/// host receives no Brain path, declaration, binding, prior state or writer.
pub fn source_web_survey(connector: &str, scope: &Json) -> Answer {
    if !matches!(connector, "web" | "rss-atom" | "web-search") {
        return unavailable(format!(
            "the optional capability host does not provide {connector:?}"
        ));
    }
    let request = serde_json::json!({
        "version": 1, "capability": "source-web-survey",
        "connector": connector, "scope": scope,
    });
    if serde_json::to_vec(&request).map_or(true, |bytes| bytes.len() > SOURCE_REQUEST_BYTES_MOST) {
        return unavailable(format!(
            "the optional web Source request is over {SOURCE_REQUEST_BYTES_MOST} bytes"
        ));
    }
    let words = match command() {
        Ok(words) => words,
        Err(why) => return unavailable(why),
    };
    source_web_survey_with(&words, connector, scope)
}

/// Ask the optional host to acquire one machine-local Git or SQLite scope.
/// The path is the current per-instance binding selected by Rust; no Brain
/// path, binding token, declaration, authority or write decision is sent.
pub fn source_local_survey(
    connector: &str,
    root: &str,
    scope: &Json,
    remote: Option<&str>,
    sensitive_decisions: &Json,
    partial_confirmed: bool,
) -> Answer {
    if !matches!(connector, "git" | "sqlite") {
        return unavailable(format!(
            "the optional capability host does not provide {connector:?}"
        ));
    }
    let request = serde_json::json!({
        "version": 1, "capability": "source-local-survey",
        "connector": connector, "root": root, "scope": scope,
        "remote": remote, "sensitive_decisions": sensitive_decisions,
        "partial_confirmed": partial_confirmed,
    });
    if serde_json::to_vec(&request).map_or(true, |bytes| bytes.len() > SOURCE_REQUEST_BYTES_MOST) {
        return unavailable(format!(
            "the optional local Source request is over {SOURCE_REQUEST_BYTES_MOST} bytes"
        ));
    }
    let words = match command() {
        Ok(words) => words,
        Err(why) => return unavailable(why),
    };
    source_local_survey_with(
        &words,
        connector,
        root,
        scope,
        remote,
        sensitive_decisions,
        partial_confirmed,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn source_local_survey_with(
    words: &[String],
    connector: &str,
    root: &str,
    scope: &Json,
    remote: Option<&str>,
    sensitive_decisions: &Json,
    partial_confirmed: bool,
) -> Answer {
    if !matches!(connector, "git" | "sqlite") {
        return unavailable("that is not an optional local Source connector");
    }
    let request = serde_json::json!({
        "version": 1, "capability": "source-local-survey",
        "connector": connector, "root": root, "scope": scope,
        "remote": remote, "sensitive_decisions": sensitive_decisions,
        "partial_confirmed": partial_confirmed,
    });
    call_with(words, request, "source-local-survey")
}

pub fn source_git_check(root: &str) -> Answer {
    let request = serde_json::json!({
        "version": 1, "capability": "source-git-check", "root": root,
    });
    let words = match command() {
        Ok(words) => words,
        Err(why) => return unavailable(why),
    };
    call_with(&words, request, "source-git-check")
}

/// Ask the optional host to check one public-web scope's options without fetching anything:
/// the registry's field check of `options`, then (with `connector_check`) the connector's own
/// check of them over `base`, the options in force.
pub fn source_web_check(
    connector: &str,
    options: &Json,
    base: Option<&Json>,
    connector_check: bool,
) -> Answer {
    if !matches!(connector, "web" | "rss-atom" | "web-search") {
        return unavailable(format!(
            "the optional capability host does not provide {connector:?}"
        ));
    }
    let request = serde_json::json!({
        "version": 1, "capability": "source-web-check", "connector": connector,
        "options": options, "base": base, "connector_check": connector_check,
    });
    if serde_json::to_vec(&request).map_or(true, |bytes| bytes.len() > SOURCE_REQUEST_BYTES_MOST) {
        return unavailable(format!(
            "the optional web Source request is over {SOURCE_REQUEST_BYTES_MOST} bytes"
        ));
    }
    let words = match command() {
        Ok(words) => words,
        Err(why) => return unavailable(why),
    };
    call_with(&words, request, "source-web-check")
}

pub(crate) fn source_web_survey_with(words: &[String], connector: &str, scope: &Json) -> Answer {
    if !matches!(connector, "web" | "rss-atom" | "web-search") {
        return unavailable("that is not an optional web Source connector");
    }
    let request = serde_json::json!({
        "version": 1, "capability": "source-web-survey",
        "connector": connector, "scope": scope,
    });
    call_with(words, request, "source-web-survey")
}

pub(crate) fn pdf_text_with(words: &[String], data: &[u8]) -> Answer {
    if words.is_empty() {
        return unavailable("the optional capability host command is empty");
    }
    let request = serde_json::json!({
        "version": 1, "capability": "pdf-text", "data_base64": base64(data),
    });
    call_with(words, request, "pdf-text")
}

fn call_with(words: &[String], request: Json, capability: &str) -> Answer {
    if words.is_empty() {
        return unavailable("the optional capability host command is empty");
    }
    let mut child = match Command::new(&words[0])
        .args(&words[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return unavailable(format!(
                "the optional capability host did not start: {error}"
            ));
        }
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = serde_json::to_vec(&request).expect("a JSON request serializes");
    let writing = std::thread::spawn(move || stdin.write_all(&input));
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reading = std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0; 16 * 1024];
        let mut over = false;
        loop {
            let n = stdout.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if kept.len().saturating_add(n) <= ANSWER_BYTES_MOST {
                kept.extend_from_slice(&chunk[..n]);
            } else {
                over = true;
            }
        }
        Ok::<_, std::io::Error>((kept, over))
    });
    let until = Instant::now() + WITHIN;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let wrote = writing.join().ok().and_then(Result::err);
    let read = reading.join().ok().and_then(Result::ok);
    let Some(status) = status else {
        return unavailable("the optional capability host exceeded its 120 second bound");
    };
    if !status.success() {
        return unavailable(format!("the optional capability host exited with {status}"));
    }
    if let Some(error) = wrote {
        return unavailable(format!(
            "the optional capability host did not read its request: {error}"
        ));
    }
    let Some((bytes, over)) = read else {
        return unavailable("the optional capability host answer could not be read");
    };
    if over {
        return unavailable(format!(
            "the optional capability host answer is over {ANSWER_BYTES_MOST} bytes"
        ));
    }
    parse(&bytes, capability)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_accepts_only_the_named_available_capability() {
        let got = parse(br#"{"version":1,"capability":"pdf-text","state":"available","extractor_id":"pdf-text@1+abc","locator_scheme":"pdf-page/1","status":"ok","text":"x","map":[]}"#, "pdf-text");
        assert!(matches!(got, Answer::Available(_)));
        assert!(matches!(
            parse(
                br#"{"version":1,"capability":"other","state":"available"}"#,
                "pdf-text"
            ),
            Answer::Unavailable(_)
        ));
        assert!(matches!(
            parse(
                br#"{"version":1,"capability":"pdf-text","state":"protocol-error"}"#,
                "pdf-text"
            ),
            Answer::Unavailable(_)
        ));
    }

    #[test]
    fn an_unavailable_host_says_so_without_becoming_a_core_error() {
        if std::env::var_os(ENV).is_none() {
            assert_eq!(
                pdf_text(b"%PDF-1.4"),
                Answer::Unavailable("the optional capability host is not configured".into())
            );
        }
    }

    #[test]
    fn web_source_protocol_accepts_only_a_bounded_survey_or_refusal() {
        let survey = br#"{"version":1,"capability":"source-web-survey","state":"available","connector":"web","outcome":"survey","survey":{"observations":[],"withheld":{},"visible":[],"refused":[],"unexamined":[]}}"#;
        assert!(matches!(
            parse(survey, "source-web-survey"),
            Answer::Available(_)
        ));
        assert!(matches!(
            parse(br#"{"version":1,"capability":"source-web-survey","state":"available","connector":"git","outcome":"survey","survey":{}}"#, "source-web-survey"),
            Answer::Unavailable(_)
        ));
    }

    #[test]
    fn local_source_protocol_requires_a_path_and_metadata() {
        let survey = br#"{"version":1,"capability":"source-local-survey","state":"available","connector":"git","root":"/repo","outcome":"survey","survey":{"observations":[],"withheld":{},"visible":[],"refused":[],"unexamined":[],"metadata":{}}}"#;
        assert!(matches!(
            parse(survey, "source-local-survey"),
            Answer::Available(_)
        ));
        assert!(matches!(
            parse(br#"{"version":1,"capability":"source-local-survey","state":"available","connector":"git","outcome":"survey","survey":{"observations":[]}}"#, "source-local-survey"),
            Answer::Unavailable(_)
        ));
    }

    #[test]
    fn rust_and_the_optional_python_host_speak_the_bounded_protocol() {
        let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let words = vec![
            python.to_string_lossy().into_owned(),
            "-c".into(),
            format!(
                "import runpy,sys;sys.path.insert(0,{:?});runpy.run_module('mentis.capability_host',run_name='__main__')",
                root.to_string_lossy()
            ),
        ];
        let got = pdf_text_with(&words, b"%PDF-1.4\nnot a complete PDF");
        let Answer::Available(got) = got else {
            panic!("the configured host is available: {got:?}");
        };
        assert_eq!(got["capability"], "pdf-text");
        assert!(got["status"].as_str().unwrap().starts_with("failed:"));
        assert_eq!(got["text"], "");
    }

    #[test]
    fn rust_and_the_optional_python_host_speak_the_web_source_protocol() {
        let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let words = vec![
            python.to_string_lossy().into_owned(),
            "-c".into(),
            format!(
                "import runpy,sys;sys.path.insert(0,{:?});runpy.run_module('mentis.capability_host',run_name='__main__')",
                root.to_string_lossy()
            ),
        ];
        let got = source_web_survey_with(
            &words,
            "web",
            &serde_json::json!({"include": ["*"], "exclude": [], "options": {"urls": []}}),
        );
        let Answer::Available(got) = got else {
            panic!("the configured host answers a deterministic refusal: {got:?}");
        };
        assert_eq!(got["outcome"], "refused");
        assert!(got["why"].as_str().unwrap().contains("at least one"));
    }
}
