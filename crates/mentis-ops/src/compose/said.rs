//! What a piece of governing material says when it is delivered: `content_of`, `_title_of`,
//! `_said_fields`, `_said_activities` and `_said_with_links`, `conversation/__init__.py`.

use std::collections::HashMap;

use crate::pyjson::Py;
use crate::{OpError, python};

use super::reader::{Entry, Reader, not_owned, python_str, stripped_or_empty};

fn form_items(form: &Py) -> Vec<(&str, &Py)> {
    match form {
        Py::Dict(items) => items
            .iter()
            .filter(|(_, declared)| declared.is_dict())
            .map(|(name, declared)| (name.as_str(), declared))
            .collect(),
        _ => Vec::new(),
    }
}

fn capitalised(name: &str) -> String {
    let words = name.replace('_', " ").to_lowercase();
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// The material's principal words: `body.get("text") or body.get("behaviour") or ""`.
pub(crate) fn primary(body: &Py) -> Result<String, OpError> {
    for name in ["text", "behaviour"] {
        match body.get(name) {
            Some(value) if value.truthy() => {
                return match value {
                    Py::Str(words) => Ok(words.clone()),
                    _ => Err(not_owned("principal words that are not text")),
                };
            }
            _ => {}
        }
    }
    Ok(String::new())
}

/// `content_of(entry, fields, form, said)`.
pub(crate) fn content_of(
    body: &Py,
    fields: &[String],
    form: &Py,
    said: &HashMap<String, String>,
) -> Result<String, OpError> {
    let primary = primary(body)?;
    if fields.is_empty() {
        return Ok(primary);
    }
    let labels: HashMap<&str, &Py> = form_items(form).into_iter().collect();
    let mut out = if primary.is_empty() {
        Vec::new()
    } else {
        vec![primary]
    };
    for name in fields {
        if matches!(name.as_str(), "text" | "behaviour" | "name" | "about") {
            continue;
        }
        let Some(value) = body.get(name) else {
            continue;
        };
        let empty = match value {
            Py::None => true,
            Py::Str(text) => text.is_empty(),
            Py::List(items) => items.is_empty(),
            Py::Dict(items) => items.is_empty(),
            _ => false,
        };
        if empty {
            continue;
        }
        let label = match labels.get(name.as_str()).and_then(|declared| {
            declared
                .get("delivered_label")
                .filter(|label| label.truthy())
                .or_else(|| declared.get("label").filter(|label| label.truthy()))
        }) {
            Some(label) => python_str(label)?,
            None => capitalised(name),
        };
        let words = match (said.get(name).filter(|words| !words.is_empty()), value) {
            (Some(words), _) => format!("{label}:\n{words}"),
            (None, Py::List(items)) => {
                let mut lines = Vec::with_capacity(items.len());
                for item in items {
                    lines.push(format!("- {}", python_str(item)?));
                }
                format!("{label}:\n{}", lines.join("\n"))
            }
            (None, Py::Bool(value)) => format!("{label}: {}", if *value { "yes" } else { "no" }),
            (None, Py::Str(text)) if python::strip(text).contains('\n') => {
                format!("{label}:\n{}", python::strip(text))
            }
            (None, value) => format!("{label}: {}", python_str(value)?),
        };
        out.push(words);
    }
    Ok(out.join("\n\n"))
}

/// `(content_of(entry) or "").strip().split("\n")[0][:60]`.
fn opening(body: &Py) -> Result<String, OpError> {
    let words = primary(body)?;
    Ok(python::strip(&words)
        .split('\n')
        .next()
        .unwrap_or("")
        .chars()
        .take(60)
        .collect())
}

impl Reader<'_> {
    /// `_title_of`: `name — about` for a Kind that declares a `form`.
    pub(crate) fn title_of(&mut self, entry: &Entry) -> Result<String, OpError> {
        let (fields, form) = self.rendering(entry.kind_of())?;
        if !form.truthy() {
            return Ok(String::new());
        }
        let mut said = Vec::new();
        for name in ["name", "about"] {
            if !fields.iter().any(|field| field == name) {
                continue;
            }
            if let Some(Py::Str(value)) = entry.body.get(name) {
                let value = python::strip(value);
                if !value.is_empty() {
                    said.push(value.to_owned());
                }
            }
        }
        Ok(said.join(" — "))
    }

    /// `named_ref`: `Name (ent-…)`, saying when the material does not stand.
    fn named_ref(&mut self, reference: &Py) -> Result<String, OpError> {
        let Py::Str(reference) = reference else {
            return Err(not_owned("a reference that is not text"));
        };
        let Some(entry) = self.entry(reference)? else {
            return Ok(format!("{reference} (not in this record)"));
        };
        let participant = entry.is("participant");
        let mut name = String::new();
        if participant {
            name = self.alias(reference)?;
            if name == *reference {
                // `alias` answers the reference itself where the Participant has no alias, and
                // `body.get("alias")` is then that reference: the same words.
            }
        }
        if name.is_empty() {
            for field in ["alias", "name"] {
                match entry.body.get(field) {
                    Some(value) if value.truthy() => {
                        name = python_str(value)?;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if name.is_empty() {
            name = opening(&entry.body)?;
        }
        if name.is_empty() {
            name = entry.kind_of().to_owned();
        }
        let held = if participant {
            ""
        } else {
            match self.why_not(reference)? {
                None => "",
                Some("superseded") => ", superseded",
                Some(_) => ", not established",
            }
        };
        Ok(format!("{name} ({reference}{held})"))
    }

    /// `_said_discipline`: an activity's Discipline as the carrier reads it.
    fn said_discipline(&mut self, reference: &str) -> Result<String, OpError> {
        let current = self.current_of(reference)?;
        let Some(now) = current.entry.as_deref() else {
            return Ok(format!(
                "{reference} ({}; it reaches nobody)",
                current.why.unwrap_or_default()
            ));
        };
        let entry = self
            .entry(now)?
            .ok_or_else(|| not_owned("a Discipline that moved while it was read"))?;
        let mut name = match entry.body.get("name") {
            Some(value) if value.truthy() => python_str(value)?,
            _ => String::new(),
        };
        if name.is_empty() {
            let words = primary(&entry.body)?;
            name = python::strip(&words).chars().take(60).collect();
        }
        if name.is_empty() {
            name = reference.to_owned();
        }
        let mut notes = Vec::new();
        if current.superseded {
            notes.push(format!(
                "this procedure names {reference}, superseded by it"
            ));
        }
        if !current.stands {
            notes.push("not established; it reaches nobody until it is".to_owned());
        }
        Ok(if notes.is_empty() {
            format!("{name} ({now})")
        } else {
            format!("{name} ({now}; {})", notes.join("; "))
        })
    }

    /// `_said_activities`.
    fn said_activities(&mut self, reference: &str, rows: &[Py]) -> Result<String, OpError> {
        let mut lines = Vec::new();
        for (at, row) in rows.iter().filter(|row| row.is_dict()).enumerate() {
            let key = match row.get("key") {
                Some(key) if key.truthy() => python_str(key)?,
                _ => "?".to_owned(),
            };
            lines.push(format!(
                "{}. {key} — {}",
                at + 1,
                stripped_or_empty(row.get("what"))?
            ));
            let mut said = Vec::new();
            match row.get("who") {
                Some(who) if who.truthy() => {
                    if !who.is_dict() {
                        return Err(not_owned("an activity whose `who` is not an object"));
                    }
                    if let Some(persona) = who.get("persona").filter(|v| v.truthy()) {
                        said.push(format!("as Persona {}", self.named_ref(persona)?));
                    }
                    if let Some(participant) = who.get("participant").filter(|v| v.truthy()) {
                        said.push(self.named_ref(participant)?);
                    }
                    if let Some(role) = who.get("role").filter(|v| v.truthy()) {
                        said.push(format!("role: {}", python_str(role)?));
                    }
                }
                _ => {}
            }
            if !said.is_empty() {
                lines.push(format!("   Carried by: {}", said.join("; ")));
            }
            let disciplines: Vec<String> = match row.get("disciplines") {
                Some(Py::List(items)) => items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect(),
                Some(other) if other.truthy() => {
                    return Err(not_owned("an activity whose Disciplines are not a list"));
                }
                _ => Vec::new(),
            };
            if !disciplines.is_empty() {
                let mut named = Vec::new();
                for discipline in &disciplines {
                    named.push(self.said_discipline(discipline)?);
                }
                lines.push(format!("   Disciplines: {}", named.join("; ")));
            }
            if let Some(done) = row.get("done_when").filter(|v| v.truthy()) {
                lines.push(format!(
                    "   Done when: {}",
                    python::strip(&python_str(done)?)
                ));
            }
            if row.get("coordinates").is_some_and(Py::truthy) {
                lines.push(
                    "   Coordinates: carrying it out takes work this run does not carry (such \
                     as picking up discovered work), which needs the request to have been \
                     granted `coordinate`"
                        .to_owned(),
                );
            }
            if let Some(tier) = row.get("default_tier").filter(|v| v.truthy()) {
                lines.push(format!("   Default tier: {}", python_str(tier)?));
            }
            if row.get("authority_sensitive").is_some_and(Py::truthy) {
                lines.push("   Authority-sensitive: its work needs frontier, high".to_owned());
            }
            lines.push(format!(
                "   Delegate it with activity: \"{reference}#{key}\""
            ));
        }
        lines.push(format!(
            "How these are carried out: hand an activity on with `delegate`, naming `activity: \
             \"{reference}#<key>\"`; the child receives THAT activity's Persona and Disciplines \
             (the references above) at their current versions: a `persona` you name replaces the \
             activity's, a `governed` list you name is joined by its Disciplines, and `governed: \
             []` gives none. This procedure itself is not passed on. Nothing moves from one \
             activity to the next by itself: wait for what you need back (`return_to_me`, \
             `await_work`), ask any decision reserved to the owner with `request_decision` and \
             never make it yourself. How far the work has got is read from the record, not kept \
             anywhere."
        ));
        Ok(lines.join("\n"))
    }

    /// `_said_fields`: the fields `content_of` cannot put into words alone.
    fn said_fields(
        &mut self,
        entry: &Entry,
        form: &Py,
    ) -> Result<HashMap<String, String>, OpError> {
        let mut out = HashMap::new();
        for (name, declared) in form_items(form) {
            let Some(value) = entry.body.get(name).filter(|value| value.truthy()) else {
                continue;
            };
            match (declared.get("input").and_then(Py::as_str), value) {
                (Some("participant" | "persona"), Py::Str(_)) => {
                    out.insert(name.to_owned(), self.named_ref(value)?);
                }
                (Some("activities"), Py::List(rows)) => {
                    out.insert(name.to_owned(), self.said_activities(&entry.id, rows)?);
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// `activities_of`: the activity rows this material carries.
    pub(crate) fn activities_of(&mut self, entry: &Entry) -> Result<Vec<Py>, OpError> {
        let Some(kind) = entry.kind.clone() else {
            return Ok(Vec::new());
        };
        let (_, form) = self.rendering(&kind)?;
        let mut out = Vec::new();
        for (name, declared) in form_items(&form) {
            if declared.get("input").and_then(Py::as_str) != Some("activities") {
                continue;
            }
            if let Some(Py::List(rows)) = entry.body.get(name) {
                out.extend(
                    rows.iter()
                        .filter(|row| row.is_dict() && row.get("key").is_some_and(Py::truthy))
                        .cloned(),
                );
            }
        }
        Ok(out)
    }

    /// `_said_with_links`: the declared fields, labelled, then what it draws on, listed.
    pub(crate) fn said_with_links(&mut self, entry: &Entry) -> Result<String, OpError> {
        let (fields, form) = self.rendering(entry.kind_of())?;
        let said_fields = self.said_fields(entry, &form)?;
        let said = content_of(&entry.body, &fields, &form, &said_fields)?;
        let links = self.links_from("draws-on", &[entry.id.as_str()])?;
        let links = self.in_force(links)?;
        let mut lines = Vec::new();
        for link in links {
            if self.inert(&link.to)? {
                continue;
            }
            let Some(target) = self.entry(&link.to)? else {
                continue;
            };
            let label = match link.body.get("label") {
                Some(label) if label.truthy() => format!(" \"{}\"", python_str(label)?),
                _ => String::new(),
            };
            let role = match link.body.get("role") {
                Some(role) if role.truthy() => python_str(role)?,
                _ => "reference".to_owned(),
            };
            let how = if target.family == "admission" {
                "read_artifact"
            } else {
                "resolve"
            };
            lines.push(format!("[{role}] {}{label} — {how}", link.to));
        }
        if lines.is_empty() {
            return Ok(said);
        }
        lines.insert(
            0,
            "Draws on (listed by reference, not included; read one when it is needed):".to_owned(),
        );
        Ok(if said.is_empty() {
            lines.join("\n")
        } else {
            format!("{said}\n\n{}", lines.join("\n"))
        })
    }
}
