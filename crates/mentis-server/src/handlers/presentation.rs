//! The presentation reads Quiet makes while loading a page.  Presentation is current UI state
//! beside the append-only record; no record query or writer is involved.

use std::fs;

use mentis_ops::pyjson::{Py, dict, loads};
use sha2::{Digest, Sha256};

use super::{Ask, Context, Door, Reply, Route};

pub const PRESENTATION: Route = Route {
    name: "presentation",
    door: Door::Api,
    answer: presentation,
};

pub const PICTURE: Route = Route {
    name: "presentation-picture",
    // Python serves these bytes before `_missing_client`, with the artifact protections.
    door: Door::PresentationPicture,
    answer: picture,
};

const VERSION: i64 = 1;
const MAX_LOOKS: usize = 100;
const MAX_CHOSEN: usize = 5_000;
const MAX_VALUE: usize = 2_000;

const TOKENS: &[&str] = &[
    "--canvas",
    "--canvas-ink",
    "--canvas-image",
    "--canvas-image-opacity",
    "--canvas-image-position",
    "--canvas-image-blur",
    "--canvas-drift",
    "--canvas-veil",
    "--reading-veil",
    "--reading-fade",
    "--reading-blur",
    "--surface",
    "--surface-sunken",
    "--surface-deep",
    "--surface-raised",
    "--raised",
    "--on-canvas",
    "--on-canvas-blur",
    "--text",
    "--text-dim",
    "--text-faint",
    "--line",
    "--line-strong",
    "--wash",
    "--wash-strong",
    "--selection",
    "--accent",
    "--accent-ink",
    "--accent-soft",
    "--accent-wash",
    "--attention",
    "--attention-soft",
    "--live",
    "--live-soft",
    "--ok",
    "--fail",
    "--edge",
    "--who-tint",
    "--who-1",
    "--who-2",
    "--who-3",
    "--who-4",
    "--who-5",
    "--who-6",
];

fn empty() -> Py {
    dict([
        ("version", Py::int(VERSION)),
        ("looks", Py::List(vec![])),
        (
            "choices",
            dict([("brain", Py::None), ("conversations", Py::Dict(vec![]))]),
        ),
    ])
}

fn unreadable(why: &str) -> Py {
    let mut out = empty();
    out.set("unreadable", Py::str(why));
    out
}

fn fields(value: &Py) -> Option<&[(String, Py)]> {
    match value {
        Py::Dict(items) => Some(items),
        _ => None,
    }
}

fn python_one(value: Option<&Py>) -> bool {
    match value {
        Some(Py::Bool(true)) => true,
        Some(Py::Int(n)) => n == "1",
        Some(Py::Float(n)) => *n == 1.0,
        _ => false,
    }
}

fn ascii_choice(value: &Py) -> bool {
    let Some(value) = value.as_str() else {
        return false;
    };
    look_id(value) || built_in(value)
}

fn look_id(value: &str) -> bool {
    value.len() == 17
        && value.starts_with("look-")
        && value[5..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn built_in(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn conversation_id(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn number(value: Option<&Py>, default: f64, lo: f64, hi: f64) -> Result<f64, ()> {
    let number = match value {
        None => default,
        Some(Py::Int(n)) => n.parse::<f64>().map_err(|_| ())?,
        Some(Py::Float(n)) => *n,
        _ => return Err(()),
    };
    if number.is_finite() && (lo..=hi).contains(&number) {
        Ok(number)
    } else {
        Err(())
    }
}

fn created(value: Option<&Py>) -> f64 {
    match value {
        Some(Py::Bool(value)) => f64::from(*value as u8),
        Some(Py::Int(n)) => n.parse().unwrap_or(0.0),
        Some(Py::Float(n)) => *n,
        _ => 0.0,
    }
}

fn name(value: Option<&Py>) -> Result<String, ()> {
    let Some(value) = value.and_then(Py::as_str) else {
        return Err(());
    };
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() || value.chars().count() > 80 {
        Err(())
    } else {
        Ok(value)
    }
}

fn value(name: &str, raw: &Py) -> Result<String, ()> {
    let Some(raw) = raw.as_str() else {
        return Err(());
    };
    if raw.chars().count() > MAX_VALUE {
        return Err(());
    }
    let value = raw.trim().to_lowercase();
    if name == "--canvas-image" {
        return matches!(
            value.as_str(),
            "none" | "url('__wide__')" | "url('__tall__')"
        )
        .then_some(value)
        .ok_or(());
    }
    if !value.chars().all(|c| {
        c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || matches!(c, '#' | '%' | '.' | ',' | '(' | ')' | '-')
            || c.is_whitespace()
    }) {
        return Err(());
    }
    let allowed = [
        "rgb",
        "rgba",
        "linear-gradient",
        "radial-gradient",
        "color-mix",
    ];
    let chars: Vec<char> = value.chars().collect();
    for (at, character) in chars.iter().enumerate() {
        if *character != '(' {
            continue;
        }
        let mut end = at;
        while end > 0 && chars[end - 1].is_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && (chars[start - 1].is_ascii_lowercase() || chars[start - 1] == '-') {
            start -= 1;
        }
        let function: String = chars[start..end].iter().collect();
        if start < end && !allowed.contains(&function.as_str()) {
            return Err(());
        }
    }
    let mut depth = 0i32;
    for character in chars {
        if character == '(' {
            depth += 1;
        } else if character == ')' {
            depth -= 1;
            if depth < 0 {
                return Err(());
            }
        }
    }
    (depth == 0).then_some(value).ok_or(())
}

fn tokens(raw: Option<&Py>) -> Result<Py, ()> {
    let Some(items) = raw.and_then(fields) else {
        return Err(());
    };
    if items.len() > 80 {
        return Err(());
    }
    let mut out = Vec::with_capacity(items.len());
    for (key, raw) in items {
        if !TOKENS.contains(&key.as_str()) {
            return Err(());
        }
        out.push((key.clone(), Py::str(value(key, raw)?)));
    }
    Ok(Py::Dict(out))
}

fn theme(raw: Option<&Py>) -> Result<Py, ()> {
    let raw = raw.and_then(fields).ok_or(())?;
    let get = |key: &str| {
        raw.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    };
    let scheme = get("scheme").and_then(Py::as_str).ok_or(())?;
    if !matches!(scheme, "dark" | "light") {
        return Err(());
    }
    let backdrop = match get("backdrop") {
        None => "picture",
        Some(value) => value.as_str().ok_or(())?,
    };
    if !matches!(backdrop, "picture" | "plain") {
        return Err(());
    }
    let swatch = match get("swatch") {
        Some(value) if value.truthy() => value.as_list().ok_or(())?,
        _ => &[],
    };
    if swatch.len() != 3 {
        return Err(());
    }
    let mut normalized_swatch = Vec::with_capacity(3);
    for colour in swatch {
        let colour = colour.as_str().ok_or(())?.to_lowercase();
        if colour.len() != 7
            || !colour.starts_with('#')
            || !colour[1..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(());
        }
        normalized_swatch.push(Py::str(colour));
    }
    let measured_value = get("measured");
    let measured = match measured_value {
        Some(value) if value.truthy() => match value {
            Py::Dict(items) => items.as_slice(),
            // Python accepts another container when none of the three names is in it; if one is,
            // its following string-key subscript raises and `_look_or_none` drops the look.
            Py::List(items)
                if !["wide", "tall", "rail"]
                    .iter()
                    .any(|key| items.contains(&Py::str(*key))) =>
            {
                &[]
            }
            Py::Str(text)
                if !["wide", "tall", "rail"]
                    .iter()
                    .any(|key| text.contains(key)) =>
            {
                &[]
            }
            _ => return Err(()),
        },
        _ => &[],
    };
    let mut normalized_measured = Vec::new();
    for key in ["wide", "tall", "rail"] {
        if let Some((_, value)) = measured.iter().find(|(name, _)| name == key) {
            normalized_measured.push((
                key.to_owned(),
                Py::Float(number(Some(value), 0.0, 0.0, 21.0)?),
            ));
        }
    }
    Ok(dict([
        ("scheme", Py::str(scheme)),
        ("backdrop", Py::str(backdrop)),
        ("wide", tokens(get("wide"))?),
        ("tall", tokens(get("tall"))?),
        ("swatch", Py::List(normalized_swatch)),
        ("floor", Py::Float(number(get("floor"), 0.0, 0.0, 1.0)?)),
        ("veil", Py::Float(number(get("veil"), 0.0, 0.0, 1.0)?)),
        ("measured", Py::Dict(normalized_measured)),
    ]))
}

fn one_look(raw: &Py) -> Option<Py> {
    let raw = fields(raw)?;
    let get = |key: &str| {
        raw.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    };
    let id = get("id")?.as_str()?;
    if !look_id(id) {
        return None;
    }
    let picture_value = get("pictures");
    let pictures = match picture_value {
        Some(value) if value.truthy() => fields(value)?,
        _ => &[],
    };
    if pictures.iter().any(|(key, value)| {
        !matches!(key.as_str(), "wide" | "tall") || !value.as_str().is_some_and(sha)
    }) {
        return None;
    }
    Some(dict([
        ("id", Py::str(id)),
        ("name", Py::str(name(get("name")).ok()?)),
        ("created", Py::Float(created(get("created")))),
        ("theme", theme(get("theme")).ok()?),
        ("pictures", Py::Dict(pictures.to_vec())),
    ]))
}

fn read(root: &std::path::Path) -> Py {
    let path = root.join("presentation").join("looks.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(_) => return unreadable("looks.json could not be read; showing the defaults"),
    };
    let Some(raw) = loads(&text) else {
        return unreadable("looks.json could not be read; showing the defaults");
    };
    let Some(raw_fields) = fields(&raw) else {
        return unreadable("looks.json is not a version 1 list; showing the defaults");
    };
    let get = |key: &str| {
        raw_fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    };
    if !python_one(get("version")) {
        return unreadable("looks.json is not a version 1 list; showing the defaults");
    }
    let raw_looks = get("looks");
    let mut dropped = 0usize;
    let mut looks = Vec::new();
    match raw_looks {
        Some(Py::List(items)) => {
            for item in items {
                match one_look(item) {
                    Some(look) => looks.push(look),
                    None => dropped += 1,
                }
            }
        }
        Some(Py::None) | None => {}
        Some(_) => dropped += 1,
    }
    looks.truncate(MAX_LOOKS);

    let choices = get("choices").and_then(fields).unwrap_or(&[]);
    let choice = |key: &str| {
        choices
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    };
    let brain = choice("brain")
        .filter(|value| ascii_choice(value))
        .cloned()
        .unwrap_or(Py::None);
    let conversations = choice("conversations").and_then(fields).unwrap_or(&[]);
    let conversations = conversations
        .iter()
        .take(MAX_CHOSEN)
        .filter(|(key, value)| conversation_id(key) && ascii_choice(value))
        .cloned()
        .collect();
    let mut out = dict([
        ("version", Py::int(VERSION)),
        ("looks", Py::List(looks)),
        (
            "choices",
            dict([("brain", brain), ("conversations", Py::Dict(conversations))]),
        ),
    ]);
    if dropped != 0 {
        out.set("dropped", Py::int(dropped));
    }
    out
}

fn presentation(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/presentation" {
        return Reply::NotOwned;
    }
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: read(&context.brain).dumps().into_bytes(),
    }
}

fn picture_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

fn picture(context: &Context, ask: &Ask) -> Reply {
    let Some(wanted) = ask.path.strip_prefix("/api/presentation/pictures/") else {
        return Reply::NotOwned;
    };
    let not_found = || Reply::Answer {
        status: 404,
        content_type: "application/json",
        body: dict([("error", Py::str("no such picture"))])
            .dumps()
            .into_bytes(),
    };
    if !sha(wanted) {
        return not_found();
    }
    let Ok(data) = fs::read(
        context
            .brain
            .join("presentation")
            .join("pictures")
            .join(wanted),
    ) else {
        return not_found();
    };
    let digest = Sha256::digest(&data);
    let actual = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let Some(content_type) = picture_type(&data) else {
        return not_found();
    };
    if actual != wanted {
        return not_found();
    }
    Reply::Answer {
        status: 200,
        content_type,
        body: data,
    }
}
