"""Author-supplied decision presentation. These fields confer no authority.

Validation belongs at agent authoring boundaries, never at the shared form
constructor (which also serves trusted permission and historical producers).
Reads preserve stored metadata, including unknown versions, without backfill.
"""
from __future__ import annotations

import copy
import json
import re
from urllib.parse import urlsplit

TYPES = ("artifact_approval", "action_approval", "choice", "free_response")
STAGES = ("design", "implementation", "integration", "deployment", "other")
PRESENTATION_KEYS = {"version", "type", "scope", "stages", "primary",
                     "primary_reason", "supporting", "applies_when", "steps",
                     "summary", "group", "recommended"}
#: `presentation.recommended`: the answer the asker recommends, and why.
RECOMMENDED_KEYS = {"answer", "because"}
#: `presentation.steps`: what the owner must do, in order, written out.
STEPS_MAX, STEP_MAX = 20, 600

#: A refusal's code, said in words the asking agent can act on. The code stays
#: the problem's identity; these words only travel with the refusal.
SAYS = {
    "self_contained_question_required":
        "the question must be answerable from its own text: once ids, paths, "
        "URLs and hashes are set aside it says almost nothing. Write in the "
        "question what is being decided and the facts it rests on; put any "
        "steps, values or commands the owner needs in presentation.steps. "
        "References only support it",
    "steps_array_1_to_20":
        "presentation.steps is a list of 1 to 20 steps, each a non-blank "
        "string of at most 600 characters, in the order the owner does them",
    "one_question_per_decision":
        "ask one question per decision: this text asks several. Put each "
        "independent question in its own entry of `questions`, with its own "
        "options and recommendation, and keep `because` an explanation",
    "options_belong_in_options":
        "the answers to choose from are written into the text as (a), (b), "
        "...: give them as `options` (each a label and its consequence) with "
        "presentation.type \"choice\", so the owner can pick one",
    "recommended_not_an_option":
        "presentation.recommended.answer must be the label of one of the "
        "question's options",
}

#: A question mark that ends a sentence (never one inside an address).
_ASKS = re.compile(r"\?(?=\s|$)")
#: Answers lettered in the text: "(a)" and "(b)".
_LETTERED = (re.compile(r"\(a\)", re.I), re.compile(r"\(b\)", re.I))


def several_questions(text) -> bool:
    """Whether text asks more than one question: two or more question marks
    that end a sentence."""
    return len(_ASKS.findall(text or "")) >= 2


def lettered_answers(text) -> bool:
    """Whether text lists answers to choose from as (a), (b)."""
    return all(r.search(text or "") for r in _LETTERED)


class InvalidDecision(ValueError):
    def __init__(self, problems):
        self.problems = problems
        super().__init__("; ".join(
            f"{p['path']}: {p['code']}"
            + (f" ({SAYS[p['code']]})" if p["code"] in SAYS else "")
            for p in problems))


# -- C1: a question must stand on its own -------------------------------------
#: What a reader cannot read in a question: record ids, addresses, paths,
#: file names and hashes. Set aside before the question's own words are counted.
_POINTERS = re.compile(r"""
      https?://\S+
    | (?<![0-9A-Za-z_-])(?:ent|opr|adm|dlv)-[0-9a-fA-F]{4,}(?![0-9A-Za-z_-])
    | [A-Za-z]:[\\/][^\s"'`<>|]*
    | (?:~|\.{1,2})?(?:[\w.-]*[\\/])+[\w.-]+
    | \b[\w-]+\.(?:md|txt|json|ya?ml|toml|ps1|py|sh|csv|log|html?|pdf|png|jpe?g|docx?|xlsx?)\b
    | \b(?=[0-9a-fA-F]*[0-9])[0-9a-fA-F]{7,64}\b
""", re.X | re.I)
#: Words that only point somewhere else. A question made of nothing but these
#: (and references) asks the owner to go and find out what it asks.
_POINTING = frozenset("""
    see answer answered read check open review per as in on at the this that
    these those please file doc docs document decision question post above
    below link it its my your reply to and or of for is here there details
    detail attached report what about re respond decide approve
""".split())


def self_contained(question) -> bool:
    """Whether a question says something once its references are set aside.
    Conservative: one ordinary word that does more than point is enough, so
    "Merge branch X into Y now?" and "Deploy?" stand; "Answer opr-...",
    "Approve ent-...?" and "See SETUP.md" do not. A question that points at
    nothing cannot send the owner elsewhere: "Approve?" and "Decide?" stand."""
    if not _POINTERS.search(question or ""):
        return bool(str(question or "").strip())
    words = re.findall(r"[^\W\d_]{2,}", _POINTERS.sub(" ", question or ""))
    return any(w.casefold() not in _POINTING for w in words)


def validate_question(raw, *, because=None, path="question", authoring=True):
    """`authoring`: the rules that hold only where an agent writes a new ask
    (C1, a question that stands on its own). Reads of stored asks leave it off,
    so nothing already recorded changes its standing."""
    problems = []

    def bad(p, code):
        problems.append({"path": p, "code": code})

    def text(v, p, limit, required=True):
        if not isinstance(v, str) or not v.strip():
            if required or v is not None:
                bad(p, "required" if v is None else "nonblank_string")
            return None
        v = v.strip()
        if len(v) > limit:
            bad(p, f"max_length_{limit}")
        return v

    def reference(v, p):
        if not isinstance(v, dict):
            bad(p, "reference_object")
            return v
        kind = v.get("kind")
        keys = {"kind", "label"}
        text(v.get("label"), p + ".label", 160)
        if kind == "record":
            keys |= {"id"}
            if not isinstance(v.get("id"), str) or not re.fullmatch(
                    r"(?:ent|opr|adm)-[0-9a-fA-F]+", v["id"]):
                bad(p + ".id", "record_identity")
        elif kind == "commit":
            keys |= {"repository", "sha"}
            text(v.get("repository"), p + ".repository", 2000)
            if not isinstance(v.get("sha"), str) or not re.fullmatch(r"[0-9a-fA-F]{40}", v["sha"]):
                bad(p + ".sha", "full_commit_hash")
        elif kind == "url":
            keys |= {"url"}
            try:
                u = urlsplit(v.get("url") if isinstance(v.get("url"), str) else "")
                if u.scheme not in ("http", "https") or not u.hostname or u.username or u.password:
                    raise ValueError()
            except ValueError:
                bad(p + ".url", "http_url")
        else:
            bad(p + ".kind", "unsupported_reference_kind")
        # SORTED, so the refusal says the same words every time (a set's order
        # is the process's hash seed's) and the Rust door can say them too.
        for k in sorted(v.keys() - keys, key=str):
            bad(p + "." + str(k), "unknown_key")
        return copy.deepcopy(v)

    if not isinstance(raw, dict):
        raise InvalidDecision([{"path": path, "code": "question_object"}])
    out = {"question": text(raw.get("question"), path + ".question", 1000),
           "because": text(raw.get("because", because), path + ".because", 2000)}
    if authoring and out["question"] and not self_contained(out["question"]):
        bad(path + ".question", "self_contained_question_required")
    if authoring and out["question"] and several_questions(out["question"]):
        bad(path + ".question", "one_question_per_decision")
    if authoring and out["because"] and several_questions(out["because"]):
        bad(path + ".because", "one_question_per_decision")
    opts = raw.get("options")
    if isinstance(opts, str):
        try:
            opts = json.loads(opts)
        except ValueError:
            pass
    if opts is not None:
        if not isinstance(opts, list) or len(opts) < 2:
            bad(path + ".options", "at_least_two")
        else:
            normalized, seen = [], set()
            for i, o in enumerate(opts):
                p = f"{path}.options[{i}]"
                o = o if isinstance(o, dict) else {}
                label = text(o.get("label"), p + ".label", 200)
                consequence = text(o.get("consequence"), p + ".consequence", 2000)
                if label and label.casefold() in seen:
                    bad(p + ".label", "duplicate_label")
                seen.add(label.casefold() if label else None)
                normalized.append({"label": label, "consequence": consequence})
            out["options"] = normalized
    meta = raw.get("presentation")
    p = path + ".presentation"
    if not isinstance(meta, dict):
        bad(p, "required" if meta is None else "object")
    else:
        for k in sorted(meta.keys() - PRESENTATION_KEYS, key=str):
            bad(p + "." + str(k), "unknown_key")
        if type(meta.get("version")) is not int or meta["version"] != 1:
            bad(p + ".version", "unsupported_version")
        typ = meta.get("type")
        if typ not in TYPES:
            bad(p + ".type", "unsupported_type")
        text(meta.get("scope"), p + ".scope", 2000)
        stages = meta.get("stages")
        if not isinstance(stages, list) or any(s not in STAGES for s in stages):
            bad(p + ".stages", "stage_array")
        elif typ in ("artifact_approval", "action_approval") and not stages:
            bad(p + ".stages", "approval_stage_required")
        if "primary" not in meta:
            bad(p + ".primary", "required")
        elif meta["primary"] is None:
            text(meta.get("primary_reason"), p + ".primary_reason", 2000)
        else:
            reference(meta["primary"], p + ".primary")
        if typ == "artifact_approval" and (
                not isinstance(meta.get("primary"), dict)
                or meta["primary"].get("kind") == "url"):
            bad(p + ".primary", "exact_artifact_required")
        if "supporting" in meta:
            refs = meta["supporting"]
            if not isinstance(refs, list) or len(refs) > 24:
                bad(p + ".supporting", "reference_array_max_24")
            else:
                for i, ref in enumerate(refs):
                    reference(ref, f"{p}.supporting[{i}]")
        for k, limit in (("applies_when", 1000), ("primary_reason", 2000)):
            if k in meta:
                text(meta[k], p + "." + k, limit)
        if "steps" in meta:
            steps = meta["steps"]
            if (not isinstance(steps, list) or not 1 <= len(steps) <= STEPS_MAX
                    or any(not isinstance(x, str) or not x.strip()
                           or len(x.strip()) > STEP_MAX for x in steps)):
                bad(p + ".steps", "steps_array_1_to_20")
        for k, limit in (("summary", 200), ("group", 120)):
            if k in meta:
                text(meta[k], p + "." + k, limit)
        if "recommended" in meta:
            rec = meta["recommended"]
            if not isinstance(rec, dict):
                bad(p + ".recommended", "object")
            else:
                for k in sorted(rec.keys() - RECOMMENDED_KEYS, key=str):
                    bad(p + ".recommended." + str(k), "unknown_key")
                answer = text(rec.get("answer"), p + ".recommended.answer", 200)
                text(rec.get("because"), p + ".recommended.because", 1000)
                labels = [o["label"].casefold() for o in out.get("options") or []
                          if isinstance(o.get("label"), str)]
                if answer and labels and answer.casefold() not in labels:
                    bad(p + ".recommended.answer", "recommended_not_an_option")
        if (authoring and opts is None and typ != "choice"
                and lettered_answers((out["question"] or "") + " " + (out["because"] or ""))):
            bad(path + ".options", "options_belong_in_options")
        if typ == "free_response" and "options" in raw:
            bad(path + ".options", "omit_for_free_response")
        if typ == "choice" and opts is None:
            bad(path + ".options", "choice_options_required")
        if typ in ("artifact_approval", "action_approval") and re.fullmatch(
                r"approve (?:this|the) work[?.! ]*", out["question"] or "", re.I):
            bad(path + ".question", "specific_approval_question_required")
        out["presentation"] = copy.deepcopy(meta)
        for k in ("scope", "primary_reason", "applies_when", "summary", "group"):
            if isinstance(out["presentation"].get(k), str):
                out["presentation"][k] = out["presentation"][k].strip()
        rec = out["presentation"].get("recommended")
        if isinstance(rec, dict):
            for k in ("answer", "because"):
                if isinstance(rec.get(k), str):
                    rec[k] = rec[k].strip()
        if isinstance(out["presentation"].get("steps"), list):
            out["presentation"]["steps"] = [x.strip() if isinstance(x, str) else x
                                            for x in out["presentation"]["steps"]]
        supporting = out["presentation"].get("supporting")
        refs = [out["presentation"].get("primary")]
        if isinstance(supporting, list):
            refs.extend(supporting)
        for ref in refs:
            if isinstance(ref, dict):
                for k in ("label", "repository"):
                    if isinstance(ref.get(k), str):
                        ref[k] = ref[k].strip()
    if problems:
        raise InvalidDecision(problems)
    return out


def validate_batch(args):
    raw = args.get("questions")
    if raw is None:
        raw = [{k: args[k] for k in ("question", "because", "options", "presentation") if k in args}]
    elif any(k in args for k in ("question", "options", "presentation")):
        raise InvalidDecision([{"path": "questions", "code": "use_shorthand_or_batch"}])
    if isinstance(raw, str):
        try:
            raw = json.loads(raw)
        except ValueError:
            pass
    if not isinstance(raw, list) or not 1 <= len(raw) <= 20:
        raise InvalidDecision([{"path": "questions", "code": "array_length_1_to_20"}])
    out, problems = [], []
    for i, q in enumerate(raw):
        try:
            out.append(validate_question(q, because=args.get("because"), path=f"questions[{i}]"))
        except InvalidDecision as exc:
            problems.extend(exc.problems)
    if problems:
        raise InvalidDecision(problems)
    return out


def fields(detail, because=None, *, generated=False):
    """Additive read fields; unsupported data is returned byte-for-value."""
    d = detail or {}
    meta = d.get("presentation")
    if "presentation" not in d:
        problems = []
        if not d.get("question"):
            problems.append({"path": "question", "code": "required"})
        if not because:
            problems.append({"path": "because", "code": "required"})
        elif isinstance(because, str) and because.strip() == "a decision only the owner can make":
            # This was also the constructor's fallback. Its presence cannot
            # establish context or tell us whether an author supplied it.
            # Preserve the stored words; report only what cannot be known.
            problems.append({"path": "because", "code": "unavailable_or_uncertain"})
        opts = d.get("options")
        if isinstance(opts, list):
            for i, o in enumerate(opts):
                if not isinstance(o, dict) or not o.get("consequence"):
                    problems.append({"path": f"options[{i}].consequence", "code": "required"})
        if generated or re.match(r"approve this work\?", str(d.get("question") or ""), re.I):
            problems.extend({"path": "presentation." + k, "code": "not_recorded"}
                            for k in ("scope", "stages"))
        state = "incomplete" if problems else "legacy"
    elif isinstance(meta, dict) and "version" in meta and (
            type(meta["version"]) is not int or meta["version"] != 1):
        state, problems = "unsupported", [{"path": "presentation.version", "code": "unsupported_version"}]
    else:
        try:
            validate_question({**d, "because": because}, path="question",
                              authoring=False)
            state, problems = "complete", []
        except InvalidDecision as exc:
            state = "incomplete"
            problems = [{"path": p["path"].removeprefix("question."), "code": p["code"]}
                        for p in exc.problems]
    return {**({"presentation": copy.deepcopy(meta)} if "presentation" in d else {}),
            "presentation_status": {"state": state, "problems": problems},
            # C7: what the ask names that Mentis does not hold, as found when
            # it was asked (`unheld`). Absent where nothing was found.
            **({"unheld": list(d["unheld"])} if isinstance(d.get("unheld"), list)
               and d["unheld"] else {})}


#: At most this many unheld references are kept with one ask.
UNHELD_MAX = 12
#: A local file path or file name written in an ask's words.
_LOCAL = re.compile(r"""
      [A-Za-z]:[\\/][^\s"'`<>|),;]*[^\s"'`<>|),;.]
    | (?<![\w:/.])/(?:[\w.-]+/)+[\w.-]*\w
    | (?<![\w/\\.])(?:[\w-]+/)+[\w-]+\.\w{1,5}\b
    | (?<![\w/\\.-])[\w-]+\.(?:md|txt|json|ya?ml|toml|ps1|py|sh|csv|log|html?|pdf|docx?|xlsx?)\b
""", re.X | re.I)


def unheld(question, holds) -> list[str]:
    """C7: WHAT A NEW ASK NAMES THAT THE OWNER CANNOT OPEN FROM MENTIS, each
    said as what it is: a local file path or file name in its words (Mentis
    holds a file only as an artifact, by its adm- id), a commit it declares
    (Git's, not Mentis's), or a record id this Brain does not hold
    (`holds(id)`). Advisory: it refuses nothing."""
    meta = question.get("presentation") if isinstance(question.get("presentation"), dict) else {}
    out = []
    for r in [meta.get("primary"), *(meta.get("supporting") or [])]:
        if not isinstance(r, dict):
            continue
        if r.get("kind") == "commit":
            out.append(f"{r.get('repository')} commit {str(r.get('sha'))[:12]}")
        elif r.get("kind") == "record" and isinstance(r.get("id"), str) and not holds(r["id"]):
            out.append(r["id"])
    words = [question.get("question"), question.get("because"), meta.get("scope"),
             *(meta.get("steps") or []),
             *(o.get("consequence") for o in question.get("options") or []
               if isinstance(o, dict))]
    for w in words:
        if isinstance(w, str):
            out += [m.group(0) for m in _LOCAL.finditer(w)]
    return [x[:200] for x in dict.fromkeys(out)][:UNHELD_MAX]


# MCP exposes the object and documents exact constraints; validation above is
# authoritative for shorthand, batch and completion paths alike.
REFERENCE_SCHEMA = {"oneOf": [
    {"type": "object", "properties": {
        "kind": {"const": "record"},
        "id": {"type": "string", "pattern": "^(ent|opr|adm)-[0-9a-fA-F]+$"},
        "label": {"type": "string", "minLength": 1, "maxLength": 160}},
     "required": ["kind", "id", "label"], "additionalProperties": False},
    {"type": "object", "properties": {
        "kind": {"const": "commit"}, "repository": {"type": "string"},
        "sha": {"type": "string", "pattern": "^[0-9a-fA-F]{40}$"},
        "label": {"type": "string", "minLength": 1, "maxLength": 160}},
     "required": ["kind", "repository", "sha", "label"], "additionalProperties": False},
    {"type": "object", "properties": {
        "kind": {"const": "url"}, "url": {"type": "string", "pattern": "^https?://"},
        "label": {"type": "string", "minLength": 1, "maxLength": 160}},
     "required": ["kind", "url", "label"], "additionalProperties": False}]}

SCHEMA = {"type": "object", "description": "Version 1 author-supplied decision presentation; confers no authority.",
          "properties": {"version": {"type": "integer", "enum": [1]},
                         "type": {"type": "string", "enum": list(TYPES)},
                         "scope": {"type": "string", "minLength": 1, "maxLength": 2000},
                         "stages": {"type": "array", "items": {"type": "string", "enum": list(STAGES)}},
                         "primary": {"anyOf": [REFERENCE_SCHEMA, {"type": "null"}]},
                         "primary_reason": {"type": "string", "maxLength": 2000},
                         "supporting": {"type": "array", "maxItems": 24, "items": REFERENCE_SCHEMA},
                         "applies_when": {"type": "string", "maxLength": 1000},
                         "steps": {"type": "array", "minItems": 1, "maxItems": STEPS_MAX,
                                   "description": "Optional. What the owner must do, in order, "
                                                  "each step written out with the exact values, "
                                                  "names, addresses and commands it needs -- "
                                                  "never only a link to where they are.",
                                   "items": {"type": "string", "minLength": 1, "maxLength": STEP_MAX}},
                         "summary": {"type": "string", "minLength": 1, "maxLength": 200,
                                     "description": "What is being decided, in one short line: "
                                                    "what the owner reads in Needs You before "
                                                    "opening anything."},
                         "group": {"type": "string", "minLength": 1, "maxLength": 120,
                                   "description": "The topic this decision is listed under with "
                                                  "related ones (same words for the same group). "
                                                  "Grouped decisions are still answered one by one."},
                         "recommended": {"type": "object",
                                         "description": "The answer you recommend and why. With "
                                                        "options, `answer` is one option's label.",
                                         "properties": {
                                             "answer": {"type": "string", "minLength": 1, "maxLength": 200},
                                             "because": {"type": "string", "minLength": 1, "maxLength": 1000}},
                                         "required": ["answer", "because"], "additionalProperties": False}},
          "required": ["version", "type", "scope", "stages", "primary"], "additionalProperties": False}

QUESTION_SCHEMA = {"type": "object", "properties": {
    "question": {"type": "string", "minLength": 1, "maxLength": 1000},
    "because": {"type": "string", "minLength": 1, "maxLength": 2000},
    "options": {"type": "array", "minItems": 2, "items": {"type": "object", "properties": {
        "label": {"type": "string", "minLength": 1, "maxLength": 200},
        "consequence": {"type": "string", "minLength": 1, "maxLength": 2000}},
        "required": ["label", "consequence"]}},
    "presentation": SCHEMA}, "required": ["question", "presentation"]}

APPROVAL_SCHEMA = {"oneOf": [
    {"type": "object", "properties": {
        "mode": {"const": "existing"}, "form": {"type": "string"},
        "questions": {"type": "array", "minItems": 1, "maxItems": 20,
                      "items": {"type": "string"}}},
     "required": ["mode", "form", "questions"], "additionalProperties": False},
    {"type": "object", "properties": {
        "mode": {"const": "create"}, "because": {"type": "string"},
        "questions": {"type": "array", "minItems": 1, "maxItems": 20,
                      "items": QUESTION_SCHEMA}},
     "required": ["mode", "questions"], "additionalProperties": False}]}
