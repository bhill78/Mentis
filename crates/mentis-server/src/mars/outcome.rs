//! Python-parity inspection of the terminal fenced outcome claim in a runtime reply.
//!
//! The parser is intentionally Markdown-small: it recognizes top-level fences, never repairs a
//! malformed block, and returns the original reply plus a bounded diagnostic when something that
//! looks like a claim is not one.

use std::collections::BTreeSet;

use mentis_record::pyjson::{self, Py};

#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub result: String,
    pub summary: String,
    pub evidence: Vec<String>,
    pub approval: Option<Py>,
    pub owner_wait: Option<String>,
    /// The keys Mentis does not read, in `_parse_body`'s insertion order (`completion.normalize`).
    pub extra: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Unclaimed {
    pub kind: &'static str,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    pub claim: Option<Claim>,
    pub text: String,
    pub unclaimed: Option<Unclaimed>,
}

#[derive(Clone, Debug)]
struct Open {
    mark: u8,
    count: usize,
    info: String,
    start: usize,
    body: usize,
}

pub fn inspect(text: &str) -> Inspection {
    let (blocks, dangling) = scan(text);
    let no = |kind, detail: Option<String>| Inspection {
        claim: None,
        text: text.to_owned(),
        unclaimed: Some(Unclaimed {
            kind,
            why: format!(
                "{}{}",
                why(kind),
                detail.map_or(String::new(), |detail| format!(" ({detail})"))
            ),
        }),
    };
    if dangling.as_ref().is_some_and(|open| open.info == "outcome") {
        return no("unterminated", None);
    }
    if blocks.is_empty() {
        if has_outcome_fence(text) {
            return no(
                if dangling.is_some() {
                    "unterminated"
                } else {
                    "quoted-only"
                },
                None,
            );
        }
        return Inspection {
            claim: None,
            text: text.to_owned(),
            unclaimed: None,
        };
    }
    let (start, end, body) = blocks.last().expect("not empty");
    if !text[*end..].trim().is_empty() {
        return no("not-last", None);
    }
    let values = result_values(body);
    if values.is_empty() || values.iter().all(|value| value.is_empty()) {
        return no("no-result", None);
    }
    let normalized = values
        .iter()
        .map(|value| normalize_result(value))
        .collect::<Vec<_>>();
    if let Some(at) = normalized.iter().position(Option::is_none) {
        return no(
            "bad-result",
            // `{one_line(bad, 40)!r}`: Python's own quoting, never Rust's.
            Some(format!("got {}", {
                let said = one_line(&values[at], 40);
                pyjson::repr(&said).unwrap_or_else(|| format!("'{said}'"))
            })),
        );
    }
    let known = normalized
        .iter()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>();
    if known.len() > 1 {
        return no(
            "two-results",
            Some(known.into_iter().collect::<Vec<_>>().join(", ")),
        );
    }
    let parsed = match parse_body(body) {
        Ok(parsed) => parsed,
        Err(error) => return no("bad-approval", Some(one_line(&error, 120))),
    };
    let Some(claim) = normalize(parsed) else {
        return no("no-result", None);
    };
    Inspection {
        claim: Some(claim),
        text: text[..*start].trim().to_owned(),
        unclaimed: None,
    }
}

impl Claim {
    pub fn detail(&self) -> Py {
        let mut detail = pyjson::dict([
            ("result", Py::str(&self.result)),
            ("summary", Py::str(&self.summary)),
            (
                "evidence",
                Py::List(self.evidence.iter().map(Py::str).collect()),
            ),
        ]);
        if let Some(approval) = &self.approval {
            detail.set("approval", approval.clone());
        }
        if let Some(owner_wait) = &self.owner_wait {
            detail.set("owner_wait", Py::str(owner_wait));
        }
        if !self.extra.is_empty() {
            detail.set(
                "extra",
                Py::Dict(
                    self.extra
                        .iter()
                        .map(|(key, value)| (key.clone(), Py::str(value)))
                        .collect(),
                ),
            );
        }
        detail
    }

    pub fn rendered(&self, who: &str) -> String {
        let word = match self.result.as_str() {
            "partly" => "partly done",
            "not-met" => "not met",
            _ => "met",
        };
        let mut line = format!("Claim by {}: {word}", markdown_line(who, 60));
        if !self.summary.is_empty() {
            line.push_str(&format!(" — {}", markdown_line(&self.summary, 300)));
        }
        if !self.evidence.is_empty() {
            let shown = self
                .evidence
                .iter()
                .take(5)
                .map(|item| markdown_line(item, 120))
                .collect::<Vec<_>>()
                .join("; ");
            line.push_str(&format!(" · evidence: {shown}"));
            if self.evidence.len() > 5 {
                line.push_str(&format!(" (+{} more)", self.evidence.len() - 5));
            }
        }
        line.push_str(" (the agent's claim; what Mentis recorded is shown with the work)");
        line
    }
}

fn markdown_line(value: &str, most: usize) -> String {
    let value = one_line(value, most);
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(
            character,
            '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '<' | '>' | '|' | '~'
        ) {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

fn scan(text: &str) -> (Vec<(usize, usize, &str)>, Option<Open>) {
    let mut blocks = Vec::new();
    let mut open: Option<Open> = None;
    let mut position = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        if let Some(held) = open.as_ref() {
            if closing(bare, held.mark, held.count) {
                if held.info == "outcome" {
                    blocks.push((
                        held.start,
                        position + line.len(),
                        &text[held.body..position],
                    ));
                }
                open = None;
            }
        } else if let Some((mark, count, info, body_at)) = opening(bare) {
            open = Some(Open {
                mark,
                count,
                info,
                start: position,
                body: position + body_at.min(line.len()),
            });
        }
        position += line.len();
    }
    if position < text.len() {
        let bare = &text[position..];
        if let Some(held) = open.as_ref() {
            if closing(bare, held.mark, held.count) {
                if held.info == "outcome" {
                    blocks.push((held.start, text.len(), &text[held.body..position]));
                }
                open = None;
            }
        } else if let Some((mark, count, info, body_at)) = opening(bare) {
            open = Some(Open {
                mark,
                count,
                info,
                start: position,
                body: position + body_at,
            });
        }
    }
    (blocks, open)
}

fn opening(line: &str) -> Option<(u8, usize, String, usize)> {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return None;
    }
    let rest = &line[spaces..];
    let mark = *rest.as_bytes().first()?;
    if !matches!(mark, b'`' | b'~') {
        return None;
    }
    let count = rest.bytes().take_while(|byte| *byte == mark).count();
    if count < 3 {
        return None;
    }
    let tail = &rest[count..];
    if mark == b'`' && tail.contains('`') {
        return None;
    }
    let info = tail
        .trim_start_matches([' ', '\t'])
        .split(|character: char| character.is_whitespace() || character == '`')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some((mark, count, info, line.len() + 1))
}

fn closing(line: &str, mark: u8, at_least: usize) -> bool {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return false;
    }
    let rest = &line[spaces..];
    let count = rest.bytes().take_while(|byte| *byte == mark).count();
    count >= at_least && rest[count..].trim_matches([' ', '\t']).is_empty()
}

fn has_outcome_fence(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start_matches([' ', '\t', '>']);
        let bytes = line.as_bytes();
        let Some(mark @ (b'`' | b'~')) = bytes.first().copied() else {
            return false;
        };
        let count = bytes.iter().take_while(|byte| **byte == mark).count();
        count >= 3
            && line[count..]
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("outcome")
    })
}

fn list_item(line: &str) -> Option<&str> {
    let line = line.trim_start();
    for prefix in ["- ", "* ", "+ "] {
        if let Some(item) = line.strip_prefix(prefix) {
            return Some(item.trim());
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && matches!(line.as_bytes().get(digits), Some(b'.' | b')'))
        && line.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some(line[digits + 2..].trim());
    }
    None
}

fn key_value(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    let colon = line.find(':')?;
    let key = line[..colon].trim();
    let mut chars = key.chars();
    if !chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        || !chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
    {
        return None;
    }
    Some((
        key.to_ascii_lowercase().replace(' ', "_"),
        line[colon + 1..].trim().to_owned(),
    ))
}

/// One `_parse_body` value: a `key: value` line's text, or the list its items made of it.
#[derive(Clone, Debug)]
enum Field {
    Text(String),
    List(Vec<String>),
}

impl Field {
    /// `one_line(value, most)`: a list is its items joined with "; " first.
    fn line(&self, most: usize) -> String {
        match self {
            Field::Text(text) => one_line(text, most),
            Field::List(items) => one_line(&items.join("; "), most),
        }
    }

    /// Python's truth of the value.
    fn truthy(&self) -> bool {
        match self {
            Field::Text(text) => !text.is_empty(),
            Field::List(items) => !items.is_empty(),
        }
    }
}

#[derive(Default)]
struct Parsed {
    /// `_parse_body`'s dict: each key once, where it was first written, with its latest value.
    fields: Vec<(String, Field)>,
    approval: Option<Py>,
}

impl Parsed {
    fn get(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `out[key] = value`: a key already there keeps its place.
    fn set(&mut self, key: String, value: Field) {
        match self.get_mut(&key) {
            Some(held) => *held = value,
            None => self.fields.push((key, value)),
        }
    }
}

fn parse_body(body: &str) -> Result<Parsed, String> {
    let mut parsed = Parsed::default();
    let mut current: Option<String> = None;
    for raw in body.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        if let Some(item) = list_item(raw)
            && let Some(key) = current.as_ref()
        {
            // `out[current] = [first] if first else []`, then the item appended.
            let item = item.to_owned();
            match parsed.get_mut(key) {
                Some(held) => {
                    let mut items = match std::mem::replace(held, Field::List(Vec::new())) {
                        Field::Text(first) if !first.is_empty() => vec![first],
                        Field::Text(_) => Vec::new(),
                        Field::List(items) => items,
                    };
                    items.push(item);
                    *held = Field::List(items);
                }
                None => parsed.fields.push((key.clone(), Field::List(vec![item]))),
            }
            continue;
        }
        if let Some((key, mut value)) = key_value(raw) {
            if key == "result" {
                value = value
                    .split('#')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
            }
            if key == "approval" {
                if !value.starts_with('{') {
                    return Err(
                        "approval.mode: use_existing_or_create_not_artifact_shorthand".into(),
                    );
                }
                let raw = mentis_record::pyjson::loads(&value)
                    .filter(Py::is_dict)
                    .ok_or_else(|| "approval: invalid inline JSON".to_owned())?;
                parsed.approval = Some(match crate::decisions::normalize_approval(&raw) {
                    Ok(Ok(approval)) => approval,
                    Ok(Err(invalid)) => return Err(invalid.why),
                    Err(_) => return Err("approval.questions: invalid_descriptor".into()),
                });
            }
            parsed.set(key.clone(), Field::Text(value));
            current = Some(key);
        } else if current.as_deref() == Some("summary")
            && let Some(Field::Text(summary)) = parsed.get_mut("summary")
        {
            // `(out["summary"] + " " + raw.strip()).strip()`: only while it is text.
            *summary = format!("{summary} {}", raw.trim()).trim().to_owned();
        }
    }
    Ok(parsed)
}

fn result_values(body: &str) -> Vec<String> {
    body.lines()
        .filter(|line| list_item(line).is_none())
        .filter_map(key_value)
        .filter(|(key, _)| key == "result")
        .map(|(_, value)| {
            value
                .split('#')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned()
        })
        .collect()
}

/// `completion.normalize(_parse_body(body))`.
fn normalize(parsed: Parsed) -> Option<Claim> {
    // `str(value or "")`: a list is spelled as a list, which names no result.
    let result = match parsed.get("result") {
        Some(Field::Text(value)) => normalize_result(value)?,
        _ => return None,
    };
    let summary = parsed
        .get("summary")
        .map(|value| value.line(1000))
        .unwrap_or_default();
    // `outcome.get("evidence") or []`, one item where it is text; the empty ones left out.
    let evidence = match parsed.get("evidence") {
        Some(Field::Text(text)) if !text.is_empty() => vec![text.clone()],
        Some(Field::List(items)) => items.clone(),
        _ => Vec::new(),
    }
    .iter()
    .filter(|value| !value.trim().is_empty())
    .map(|value| one_line(value, 300))
    .take(50)
    .collect();
    let owner_wait = parsed
        .get("owner_wait")
        .filter(|value| value.truthy())
        .map(|value| value.line(1000));
    // `{str(k)[:40]: one_line(v, 300) ...}` in insertion order, then the first ten.
    let mut extra: Vec<(String, String)> = Vec::new();
    for (key, value) in &parsed.fields {
        if matches!(
            key.as_str(),
            "result" | "summary" | "evidence" | "approval" | "owner_wait" | "extra"
        ) {
            continue;
        }
        let key: String = key.chars().take(40).collect();
        let said = value.line(300);
        match extra.iter_mut().find(|(k, _)| *k == key) {
            Some(held) => held.1 = said,
            None => extra.push((key, said)),
        }
    }
    extra.truncate(10);
    Some(Claim {
        result: result.into(),
        summary,
        evidence,
        approval: parsed.approval,
        owner_wait,
        extra,
    })
}

fn normalize_result(value: &str) -> Option<&'static str> {
    let word = value
        .split('#')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '_'], "-")
        .trim_matches(['-', '.'])
        .to_owned();
    match word.as_str() {
        "met" | "done" | "complete" | "completed" | "yes" => Some("met"),
        "partly" | "partial" | "partially" | "partly-met" | "partially-met" => Some("partly"),
        "not-met" | "notmet" | "not" | "no" | "not-done" | "failed" | "blocked" | "abandoned"
        | "unmet" => Some("not-met"),
        _ => None,
    }
}

fn one_line(value: &str, most: usize) -> String {
    let text = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    if text.chars().count() <= most {
        return text;
    }
    let mut text = text
        .chars()
        .take(most.saturating_sub(1))
        .collect::<String>();
    text.push('…');
    text
}

fn why(kind: &str) -> &'static str {
    match kind {
        "unterminated" => {
            "its outcome block is never closed (no closing fence line), so it is not a claim"
        }
        "not-last" => {
            "its outcome block is followed by more text; only a block that ends the reply is a claim"
        }
        "no-result" => "its outcome block names no result; a claim says met, partly or not-met",
        "bad-result" => "its outcome block's result is not met, partly or not-met",
        "bad-approval" => {
            "its outcome block's approval needs complete create descriptors or exact existing question identities"
        }
        "two-results" => "its outcome block names more than one result",
        "quoted-only" => {
            "its only outcome block is inside another code block or a quote, where it is text, not a claim"
        }
        _ => "its outcome block is not a claim",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_terminal_top_level_valid_block_is_a_claim() {
        let text = "Done.\n\n```outcome\nsummary: shipped it\nresult: complete\nevidence:\n- commit abc\n- 7 tests\n```\n";
        let got = inspect(text);
        let claim = got.claim.unwrap();
        assert_eq!(got.text, "Done.");
        assert_eq!(claim.result, "met");
        assert_eq!(claim.summary, "shipped it");
        assert_eq!(claim.evidence, ["commit abc", "7 tests"]);

        assert_eq!(
            inspect("```outcome\nresult: met\n```\nmore")
                .unclaimed
                .unwrap()
                .kind,
            "not-last"
        );
        assert_eq!(
            inspect("> ```outcome\n> result: met\n> ```")
                .unclaimed
                .unwrap()
                .kind,
            "quoted-only"
        );
        assert_eq!(
            inspect("```text\n```outcome\nresult: met")
                .unclaimed
                .unwrap()
                .kind,
            "unterminated"
        );
    }

    #[test]
    fn malformed_or_conflicting_results_are_never_repaired() {
        assert_eq!(
            inspect("```outcome\nsummary: no result\n```")
                .unclaimed
                .unwrap()
                .kind,
            "no-result"
        );
        assert_eq!(
            inspect("```outcome\nresult: maybe\n```")
                .unclaimed
                .unwrap()
                .kind,
            "bad-result"
        );
        assert_eq!(
            inspect("```outcome\nresult: met\nresult: partly\n```")
                .unclaimed
                .unwrap()
                .kind,
            "two-results"
        );
        assert_eq!(
            inspect("```outcome\nresult: met\napproval: {bad}\n```")
                .unclaimed
                .unwrap()
                .kind,
            "bad-approval"
        );
        assert_eq!(
            inspect("```outcome\nresult: met\napproval:\n  question: ship it?\n```")
                .unclaimed
                .unwrap()
                .kind,
            "bad-approval"
        );
        assert_eq!(
            inspect("```outcome\nresult: met\napproval: {\"mode\":\"existing\",\"form\":\"opr-form\",\"questions\":[\"opr-question\"]}\n```")
                .claim
                .unwrap()
                .approval
                .unwrap()
                .get("mode")
                .and_then(Py::as_str),
            Some("existing")
        );
    }

    #[test]
    fn inspection_matches_the_python_dispatcher_oracle() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let cases = vec![
            "Done.\n\n```outcome\nresult: complete\nsummary: shipped it\nevidence:\n- commit abc\n- 7 tests\n```".to_owned(),
            "```outcome\nresult: met\n```\nmore".to_owned(),
            "> ```outcome\n> result: met\n> ```".to_owned(),
            "```text\n```outcome\nresult: met".to_owned(),
            "```outcome\nresult: met\nresult: partly\n```".to_owned(),
            "```outcome\nresult: met\napproval:\n  question: ship it?\n```".to_owned(),
            "```outcome\nresult: met\napproval: {\"mode\":\"existing\",\"form\":\"opr-form\",\"questions\":[\"opr-question\"]}\n```".to_owned(),
            // Keys Mentis does not read, as `_parse_body` keeps them: in the order written, a
            // key's list items joined, an empty value kept, a list summary and owner_wait.
            "```outcome\nresult: met\nzeta: last\nalpha: first\nnote: a\n- b\n- c\nempty:\nsummary: one\n- two\nowner_wait:\n- the owner\n- decides\n```".to_owned(),
            // A key written again keeps its place with its later words; a continued summary.
            "```outcome\nresult: met\nsummary: first line\nand the second\nb: 1\na: 2\nb: 3\n```".to_owned(),
            // Twelve keys (the first ten kept), two cut to the same forty characters.
            format!(
                "```outcome\nresult: partly\n{}{}\n{}1: one\n{}2: two\n```",
                (0..10).map(|n| format!("key{n}: v{n}\n")).collect::<String>(),
                "evidence: inline\n- listed",
                "k".repeat(45),
                "k".repeat(45),
            ),
            // Evidence with nothing inline, then items; a result given as a list names none.
            "```outcome\nresult: met\nevidence:\n- one\n-  \n- two\n```".to_owned(),
            "```outcome\nresult:\n- met\n```".to_owned(),
        ];
        let oracle: Vec<serde_json::Value> = crate::oracle::exchange(
            &exe,
            Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .as_path(),
            ),
            "from mentis.operational.completion import inspect\n\
             def seen(x):\n\
             \x20   got = inspect(x)\n\
             \x20   claim = got.get(\"claim\")\n\
             \x20   got[\"extra_items\"] = [list(kv) for kv in (claim or {}).get(\"extra\", {}).items()]\n\
             \x20   return got\n\
             give([seen(x) for x in take()])",
            &cases,
        );
        for (text, expected) in cases.iter().zip(oracle) {
            let got = inspect(text);
            assert_eq!(
                got.text,
                expected
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap()
            );
            assert_eq!(
                got.unclaimed.as_ref().map(|bad| bad.kind),
                expected
                    .get("unclaimed")
                    .filter(|value| !value.is_null())
                    .and_then(|value| value.get("kind"))
                    .and_then(serde_json::Value::as_str)
            );
            let expected_claim = expected.get("claim").filter(|value| !value.is_null());
            assert_eq!(got.claim.is_some(), expected_claim.is_some());
            if let (Some(got), Some(expected)) = (got.claim, expected_claim) {
                assert_eq!(got.result, expected["result"].as_str().unwrap());
                assert_eq!(got.summary, expected["summary"].as_str().unwrap());
                assert_eq!(
                    got.evidence,
                    expected["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|value| value.as_str().unwrap().to_owned())
                        .collect::<Vec<_>>()
                );
                assert_eq!(got.approval.is_some(), expected.get("approval").is_some());
                assert_eq!(
                    got.owner_wait.as_deref(),
                    expected.get("owner_wait").and_then(serde_json::Value::as_str),
                    "{text}"
                );
            }
            let items: Vec<(String, String)> = expected["extra_items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|kv| {
                    (kv[0].as_str().unwrap().to_owned(), kv[1].as_str().unwrap().to_owned())
                })
                .collect();
            let got_items = inspect(text).claim.map(|c| c.extra).unwrap_or_default();
            assert_eq!(got_items, items, "{text}");
        }
    }
}
