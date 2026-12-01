//! The kept current work's items (`work_overview.project`), projected beside the writer.
//!
//! Built in steps (`docs/rust/M3-REMAINING.md`, "`work_overview`: what it needs"). Today: a
//! trunk's status as an item reads it ([`trunk_status_json`], `work.trunk_status`), read through
//! [`crate::artifacts::Rec::reading`] so it is the same reading `claim_resumption` does.

use std::path::Path;

use mentis_record::ReadScope;
use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, R, Rec, Stop, fwd};
use crate::resumption::status::{Observed, trunk_status};

/// What one projection pass has already looked up (`work_overview._Ctx`): each Conversation's Turn
/// places and current name. Lives for one pass.
#[derive(Default)]
pub(crate) struct Ctx {
    places: std::collections::HashMap<String, mentis_ops::conversation_window::TurnPlaces>,
    names: std::collections::HashMap<String, Py>,
}

/// `TITLE_MAX`.
const TITLE_MAX: usize = 90;

fn says_text(value: Option<&Py>) -> R<Option<String>> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        Some(v) if !v.truthy() => Ok(None),
        Some(_) => fwd("words that aren't text"),
    }
}

impl Ctx {
    fn places(
        &mut self,
        rec: &mut Rec<'_, '_>,
        conversation: &str,
    ) -> R<&mentis_ops::conversation_window::TurnPlaces> {
        if !self.places.contains_key(conversation) {
            let mut scope = rec.scope();
            let read = mentis_ops::conversation_window::TurnPlaces::read(&mut scope, conversation)
                .or_else(|_| fwd("a Conversation's Turns this can't read"))?;
            self.places.insert(conversation.to_owned(), read);
        }
        Ok(&self.places[conversation])
    }

    /// `ctx.conversation_name(cid)`: its current name.
    pub(crate) fn conversation_name(&mut self, rec: &mut Rec<'_, '_>, cid: Option<&str>) -> R<Py> {
        let Some(cid) = cid.filter(|c| !c.is_empty()) else {
            return Ok(Py::None);
        };
        if let Some(held) = self.names.get(cid) {
            return Ok(held.clone());
        }
        let name = match rec.entry(cid)? {
            Some(e)
                if e.family.as_deref() == Some("entry")
                    && e.def_name.as_deref() == Some("conversation") =>
            {
                let body = rec.presented_body(cid)?.unwrap_or(e.body);
                body.get("name").cloned().unwrap_or(Py::None)
            }
            _ => Py::None,
        };
        self.names.insert(cid.to_owned(), name.clone());
        Ok(name)
    }

    /// `ctx.link(turn, conversation)`: a TurnLink, or `None` when there is no Turn.
    pub(crate) fn link(
        &mut self,
        rec: &mut Rec<'_, '_>,
        turn: Option<&str>,
        conversation: Option<&str>,
    ) -> R<Option<Py>> {
        let Some(turn) = turn.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let conversation = match conversation.filter(|c| !c.is_empty()) {
            Some(c) => Some(c.to_owned()),
            None => crate::thread_placement::conversation_of(rec, turn)?,
        };
        let number = match conversation.as_deref() {
            Some(c) => self.places(rec, c)?.number(turn).map_or(Py::None, Py::int),
            None => Py::None,
        };
        let name = self.conversation_name(rec, conversation.as_deref())?;
        Ok(Some(pyjson::dict([
            ("turn", Py::str(turn)),
            ("number", number),
            ("conversation", Py::opt_str(conversation.as_deref())),
            ("conversation_name", name),
        ])))
    }

    /// `ctx.replies(turn, conversation)`: how many Turns are under this one, whole.
    pub(crate) fn replies(
        &mut self,
        rec: &mut Rec<'_, '_>,
        turn: Option<&str>,
        conversation: Option<&str>,
    ) -> R<Py> {
        let (Some(turn), Some(conversation)) = (
            turn.filter(|t| !t.is_empty()),
            conversation.filter(|c| !c.is_empty()),
        ) else {
            return Ok(Py::None);
        };
        Ok(self
            .places(rec, conversation)?
            .replies(turn)
            .map_or(Py::None, Py::int))
    }

    /// `ctx.text(turn)`: the words of the Turn's own entry (`flow_text`), not its newest version.
    pub(crate) fn text(&mut self, rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<Option<String>> {
        let Some(turn) = turn.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        match rec.entry(turn)? {
            None => Ok(None),
            Some(e) => match mentis_ops::post_search::flow_text(&e.body) {
                Ok(text) => Ok(Some(text)),
                Err(_) => fwd("a Turn body this can't read"),
            },
        }
    }

    /// `_title(ctx, act)`: the question a decision form asks, else the request's words without
    /// the mentions that open them, else why it was asked; one plain line, clipped.
    pub(crate) fn title(&mut self, rec: &mut Rec<'_, '_>, act: &Act) -> R<Py> {
        use mentis_ops::current_work::text::{clip, plain_line, without_leading_mentions};
        let question = says_text(act.detail_get("question")?)?;
        let mut line = plain_line(question.as_deref());
        if line.is_none() {
            let words = self.text(rec, act.turn.as_deref())?;
            line = plain_line(words.map(|w| without_leading_mentions(&w)).as_deref());
        }
        if line.is_none() {
            line = plain_line(act.because.as_deref());
        }
        Ok(Py::opt_str(clip(line.as_deref(), TITLE_MAX).as_deref()))
    }
}

/// `trunk_status(cv, expectation, viewer=viewer, runtime=RUNTIME)`'s `state`, `you_owe`,
/// `children`, `last_act` and the carrier's Participant, as JSON with Python's spelling, at
/// `scope`'s position. `Err` says why Python words it.
pub fn trunk_status_json(
    scope: &mut dyn ReadScope,
    root: &Path,
    expectation: &str,
    viewer: Option<&str>,
    now: f64,
) -> Result<String, String> {
    let mut rec = Rec::reading(scope, root);
    match trunk_status(&mut rec, expectation, viewer, &Observed::none(), now) {
        Ok(st) => Ok(pyjson::dict([
            ("state", st.state),
            ("you_owe", st.you_owe),
            ("children", st.children),
            ("last_act", st.last_act),
            ("carrier", Py::opt_str(st.carrier.as_deref())),
        ])
        .dumps()),
        Err(Stop::Forward(why)) => Err(why.to_owned()),
        Err(Stop::Write(error)) => Err(error.to_string()),
    }
}
