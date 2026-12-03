//! `GET /api/sources/compare` (`reading.compare`): two observations of one object, what differs in
//! what was recorded, the relations one has and the other hasn't, and the first page of each text.
//! Nothing is stored; a line diff is the interface's to draw.
//!
//! Built from the readers the other owner reads answer from: `reading.provenance`
//! ([`provenance::said`]), `_bulk_admission` ([`read::bulk_admission`]), `observation(e)
//! ["relations"]` ([`links::relations`]) and `reading.read` ([`read::read_asked`]). Equality is
//! Python's `==` on what `json.loads` made of the record (`mentis_ops::asked::py_eq`).

use mentis_ops::asked::py_eq;
use mentis_ops::pyjson::{Py, loads};

use super::*;

/// What the record holds of a value, as `json.loads` makes it; absent is `None`.
fn loaded(value: Option<&Stored>) -> Result<Py, Forward> {
    match value {
        None => Ok(Py::None),
        Some(value) => loads(value.text()).ok_or(Forward::Case),
    }
}

/// `observation(_bulk_admission(corpus, ref))`.
fn observation_of(record: &dyn RecordReader, reference: &str) -> Result<Object, Forward> {
    let mut scope = record.read_scope(class())?;
    match read::bulk_admission(&mut *scope, reference)? {
        Ok(entry) => Ok(entry.obs),
        // `provenance` of the same reference was answered a moment ago: only a record that
        // changed in between says otherwise, and that is Python's to word.
        Err(_) => Err(Forward::Case),
    }
}

/// `{_rel_key(r): r for r in o.get("relations") or ()}`: each key once, at its first place, holding
/// its last relation. A key Python can't hash is its to answer.
fn keyed(observed: &Object) -> Result<Vec<(Vec<Py>, Object)>, Forward> {
    let mut out: Vec<(Vec<Py>, Object)> = Vec::new();
    for relation in links::relations(observed)? {
        let mut key = Vec::with_capacity(5);
        for field in ["rel", "syntax", "authored", "resolution", "resolved"] {
            let value = loaded(relation.get(field))?;
            if matches!(value, Py::List(_) | Py::Dict(_)) {
                return Err(Forward::Case);
            }
            key.push(value);
        }
        let same = |other: &Vec<Py>| other.iter().zip(&key).all(|(a, b)| py_eq(a, b));
        match out.iter_mut().find(|(other, _)| same(other)) {
            Some(slot) => slot.1 = relation,
            None => out.push((key, relation)),
        }
    }
    Ok(out)
}

/// `[x[k] for k in x if k not in y]`.
fn only_in(x: &[(Vec<Py>, Object)], y: &[(Vec<Py>, Object)]) -> Vec<Stored> {
    x.iter()
        .filter(|(key, _)| {
            !y.iter()
                .any(|(other, _)| other.iter().zip(key).all(|(a, b)| py_eq(a, b)))
        })
        .map(|(_, relation)| Stored::of(relation))
        .collect()
}

/// `page(ref, o)`: the first page of a present text observation, its refusal said in place.
fn page(
    record: &dyn RecordReader,
    root: &Path,
    reference: &str,
    observed: &Object,
) -> Result<Stored, Forward> {
    // `o.get("state") != "present"`.
    if !matches!(loaded(observed.get("state"))?, Py::Str(state) if state == "present") {
        return Ok(Stored::null());
    }
    // `not (o.get("encoding") or {}).get("text")`.
    let encoding = loaded(observed.get("encoding"))?;
    let text = match &encoding {
        Py::Dict(_) => encoding.get("text").is_some_and(Py::truthy),
        other if !other.truthy() => false,
        _ => return Err(Forward::Case),
    };
    if !text {
        return Ok(Stored::null());
    }
    let asked = read::Asked {
        reference: Some(reference.to_owned()),
        collection: None,
        path: None,
        offset: 0,
        length: 0,
        extraction: None,
    };
    match read::read_asked(record, root, &asked) {
        Ok(body) => {
            let text = std::str::from_utf8(&body).map_err(|_| Forward::Case)?;
            Stored::parse(text).ok_or(Forward::Case)
        }
        Err(Forward::Refused(why)) => {
            let mut said = Dict::new();
            said.say("refused", &why);
            Ok(Stored::of(&said.0))
        }
        Err(other) => Err(other),
    }
}

/// `reading.compare(corpus, a, b)`; `None` is a reference that wasn't given.
pub(super) fn compare(
    record: &dyn RecordReader,
    root: &Path,
    a: Option<&str>,
    b: Option<&str>,
) -> Answered {
    let said = |reference: Option<&str>| -> Result<Result<Object, String>, Forward> {
        match reference {
            // `_bulk_admission(corpus, None)`.
            None => Ok(Err("None is not an Admission in this corpus".to_owned())),
            Some(reference) => provenance::said(record, root, reference),
        }
    };
    let pa = match said(a)? {
        Ok(fields) => fields,
        Err(why) => return refused(&why),
    };
    let pb = match said(b)? {
        Ok(fields) => fields,
        Err(why) => return refused(&why),
    };
    let (a, b) = (a.ok_or(Forward::Case)?, b.ok_or(Forward::Case)?);
    let same_object = py_eq(&loaded(pa.get("collection"))?, &loaded(pb.get("collection"))?)
        && py_eq(&loaded(pa.get("object"))?, &loaded(pb.get("object"))?);
    if !same_object {
        return refused(
            "these are observations of two different objects; compare compares one object's \
             versions",
        );
    }
    let oa = observation_of(record, a)?;
    let ob = observation_of(record, b)?;
    let mut differences = Dict::new();
    for field in ["state", "digest", "size", "payload_type", "encoding"] {
        if !py_eq(&loaded(oa.get(field))?, &loaded(ob.get(field))?) {
            let mut both = Dict::new();
            both.put("a", oa.get_or_null(field));
            both.put("b", ob.get_or_null(field));
            differences.put(field, Stored::of(&both.0));
        }
    }
    let (ra, rb) = (keyed(&oa)?, keyed(&ob)?);
    let mut relations = Dict::new();
    relations.put("added", Stored::of(&only_in(&rb, &ra)));
    relations.put("removed", Stored::of(&only_in(&ra, &rb)));
    let mut pages = Dict::new();
    pages.put("a", page(record, root, a, &oa)?);
    pages.put("b", page(record, root, b, &ob)?);
    let mut out = Dict::new();
    out.put("collection", pa.get_or_null("collection"));
    out.put("object", pa.get_or_null("object"));
    out.put("label", pa.get_or_null("label"));
    let same_bytes = py_eq(&loaded(oa.get("digest"))?, &loaded(ob.get("digest"))?);
    out.put("a", Stored::of(&pa));
    out.put("b", Stored::of(&pb));
    out.put("same_bytes", Stored::of(&same_bytes));
    out.put("differences", Stored::of(&differences.0));
    out.put("relations", Stored::of(&relations.0));
    out.put("pages", Stored::of(&pages.0));
    out.finish()
}
