//! `Surface._history_posts` (`mentis/worker.py`): `history` of a Conversation alone, which is its
//! posts, newest first: each its reference, number, author, time, what it replies to and its first
//! line. The words in full are `resolve`'s; the acts are `history view=acts`.
//!
//! One read of the Conversation's own Turns (ids, times, authors and replies, no body), then the
//! shown ones as they now read. Nothing outside the Conversation is walked.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::Versioned;

use crate::OpError;
use crate::python;

/// `cv.contributions`' Turns, in the order their links were written, each with the post its first
/// `replies-to` names (`threads.replies_to_of`).
const POSTS: &str = "SELECT e.id, e.recorded_at, e.seq, e.attributed_to, \
     (SELECT r.link_to FROM entry r WHERE r.link_from = e.id AND r.link_relation = 'replies-to' \
      ORDER BY r.seq LIMIT 1) \
     FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
       AND +e.family = 'entry' AND +e.def_name = 'contribution' AND e.link_relation IS NULL \
     ORDER BY l.seq";

/// This read's own statements; the rest are the shared readings it calls.
pub const STATEMENTS: [&str; 1] = [POSTS];

const NOTE: &str = "posts, newest first; read one in full with resolve. Who ran what, on which \
     runtime and model, and the permission bookkeeping are history view=acts.";

/// `_post_preview` (`mentis/worker.py`): the first line of a post that says anything, at most
/// `most` characters, ending in an ellipsis whenever the post holds more than what is shown -- a
/// longer first line, or any line after it -- so a long post never looks complete.
fn preview(text: &str, most: usize) -> String {
    let mut lines = python::lines(text)
        .map(python::strip)
        .filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return String::new();
    };
    let more = lines.next().is_some();
    let length = first.chars().count();
    if length <= most && !more {
        return first.to_owned();
    }
    if length < most {
        return format!("{first}\u{2026}");
    }
    let mut cut: String = first.chars().take(most - 1).collect();
    cut.push('\u{2026}');
    cut
}

struct Post {
    id: String,
    at: f64,
    seq: i64,
    author: String,
    replies_to: Option<String>,
}

fn forward(why: &'static str) -> OpError {
    OpError::NotOwned { why: why.into() }
}

/// What `before` naming no post of the Conversation is refused with.
pub const BEFORE_UNKNOWN_POST: &str =
    "`before` names no post of this Conversation; read from the newest again";

/// The posts of `conversation`, the newest `limit` of them, as Python's `history` answers them. A
/// reference naming no Conversation holds none. `NotOwned` where a value is one Python reads its
/// own way.
///
/// STABLE PAGING: `before` names the last post of the page already read, and the page is the
/// posts after it in this order (newest first; posts of one moment in the order they were
/// linked). A later post never moves an older page. `not_returned` counts the posts still after
/// this page, and `next` names the page's last post while it is not zero.
pub fn history_posts(
    scope: &mut dyn ReadScope,
    conversation: &str,
    limit: usize,
    before: Option<&str>,
) -> Result<Py, OpError> {
    let mut posts: Vec<Post> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut odd = false;
    scope.query(POSTS, &[Param::Text(conversation)], &mut |row| {
        let text = |i: usize| -> Result<Option<String>, mentis_record::RecordError> {
            Ok(row.value(i)?.text().map(str::to_owned))
        };
        let (id, author) = (text(0)?, text(3)?);
        let at = match row.value(1)? {
            mentis_record::Value::Real(at) if at.is_finite() => Some(at),
            _ => None,
        };
        let (Some(id), Some(author), Some(at), Some(seq)) = (id, author, at, row.value(2)?.integer())
        else {
            odd = true;
            return Ok(Flow::Stop);
        };
        if seen.insert(id.clone()) {
            posts.push(Post {
                id,
                at,
                seq,
                author,
                replies_to: text(4)?,
            });
        }
        Ok(Flow::Continue)
    })?;
    if odd {
        return Err(forward("a post whose columns Python reads its own way"));
    }

    // `cv.turn_number`: its place by (`recorded_at`, write order).
    let mut ranked: Vec<usize> = (0..posts.len()).collect();
    ranked.sort_by(|&a, &b| {
        let (a, b) = (&posts[a], &posts[b]);
        a.at.total_cmp(&b.at).then(a.seq.cmp(&b.seq))
    });
    let numbers: HashMap<String, usize> = ranked
        .iter()
        .enumerate()
        .map(|(i, &p)| (posts[p].id.clone(), i + 1))
        .collect();

    let matched = posts.len();
    // Newest first; posts of one moment keep the order they were linked in (a stable sort).
    posts.sort_by(|a, b| b.at.total_cmp(&a.at));
    if let Some(before) = before.filter(|b| !b.is_empty()) {
        let Some(at) = posts.iter().position(|p| p.id == before) else {
            return Ok(pyjson::dict([
                ("refused", Py::Bool(true)),
                ("asked", Py::str("history")),
                ("why_not", Py::str(BEFORE_UNKNOWN_POST)),
            ]));
        };
        posts.drain(..=at);
    }
    let after = posts.len();
    posts.truncate(limit);

    let shown: Vec<Id> = posts.iter().map(|p| Id(p.id.clone())).collect();
    let readings = mentis_rules::now_reads_walking_only_what_changed(scope, &shown)?;
    let mut authors: Vec<Id> = posts.iter().map(|p| Id(p.author.clone())).collect();
    authors.sort();
    authors.dedup();
    let named = mentis_rules::reads(scope, &authors, Versioned::Participants)?;

    let mut rows = Vec::with_capacity(posts.len());
    for post in &posts {
        let reading = readings
            .get(&Id(post.id.clone()))
            .filter(|r| !r.python_says)
            .ok_or_else(|| forward("a post Python reads its own way"))?;
        let author = Id(post.author.clone());
        let alias = mentis_rules::alias_of(named.get(&author), &author)
            .ok_or_else(|| forward("somebody Python can't read"))?;
        let mut row = pyjson::dict([
            ("turn", Py::str(&post.id)),
            ("number", Py::int(numbers[&post.id])),
            ("at", Py::Float(post.at)),
            ("author", Py::str(&post.author)),
            ("author_alias", Py::str(alias)),
            (
                "replies_to",
                post.replies_to.as_deref().map_or(Py::None, Py::str),
            ),
        ]);
        if reading.deleted.is_some() {
            row.set("deleted", Py::Bool(true));
        } else {
            let body = pyjson::loads(&reading.body_json)
                .ok_or_else(|| forward("a body this can't read"))?;
            let said = preview(&crate::post_search::flow_text(&body)?, 200);
            row.set("said", Py::str(said));
        }
        rows.push(row);
    }
    let returned = rows.len();
    let mut out = pyjson::dict([
        ("view", Py::str("posts")),
        ("conversation", Py::str(conversation)),
        ("posts", Py::List(rows)),
        ("matched", Py::int(matched)),
        ("not_returned", Py::int(after - returned)),
        ("note", Py::str(NOTE)),
    ]);
    if after > returned
        && let Some(last) = posts.last()
    {
        out.set("next", Py::str(&last.id));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[test]
    fn a_preview_is_marked_whenever_the_post_holds_more_than_it_shows() {
        assert_eq!(preview("One line.", 200), "One line.");
        assert_eq!(preview("\n  One line.  \n\n", 200), "One line.");
        assert_eq!(
            preview("Short first line.\nAnd a second.", 200),
            "Short first line.\u{2026}"
        );
        assert_eq!(preview("Head\r\n\r\nmore", 200), "Head\u{2026}");
        let long = "x".repeat(250);
        assert_eq!(preview(&long, 200), format!("{}\u{2026}", "x".repeat(199)));
        let exact = "x".repeat(200);
        assert_eq!(preview(&exact, 200), exact);
        assert_eq!(
            preview(&format!("{exact}\nmore"), 200),
            format!("{}\u{2026}", "x".repeat(199))
        );
        assert_eq!(preview("", 200), "");
        assert_eq!(preview(" \n \n", 200), "");
    }
}
