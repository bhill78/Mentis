//! The blocks' full rules and examples (`conversation.renderers.syntax`), which
//! `check_rendering` with `syntax` returns: a dispatch carries only the brief and reads the rest
//! by reference. The words are `renderers.py`'s, held to it by `--test object_reads`.

/// Each block, in `EXAMPLES`' order: its name, its rules and its example.
pub const BLOCKS: [(&str, &str, &str); 9] = [
    (
        "checklist",
        "Optional title, name=<a name unique in the post: a lowercase letter, then up to 39 lowercase letters, digits or hyphens; without it ticks are not saved>. Body: nonempty - [ ] text or - [x] text per line (also * and X).",
        "```checklist version=1 name=checks\n- [ ] Check the result\n```",
    ),
    (
        "chart",
        "Required form=bar|line|scatter|pie|venn, x=<column>, y=<comma-separated columns>, x_label, y_label. Optional title, x_unit, y_unit; Venn: sets=\"A,B\" (2 or 3 distinct names, no &), counts=exclusive|total; bar: stack=true|false, orient=vertical|horizontal, max=<positive number>. Body: CSV header and data rows; named columns must exist; y values finite numbers or blank gaps, scatter x numeric. Pie/Venn require one y series of present nonnegative values; pie total positive. Venn x holds distinct membership keys (A, B, A&B); counts=total intersections require member totals and cannot exceed them. Stacked bars forbid negatives; max bounds values or stacked totals to 0..max. Bar options on other forms and sets/counts outside Venn are ignored with warnings.",
        "```chart version=1 form=bar x=item y=value x_label=\"Item\" y_label=\"Value\"\nitem,value\nA,1\n```",
    ),
    (
        "table",
        "Optional title, key=<unique nonempty column>, select=none|one|many, editable=<comma-separated columns>. Body: CSV header and rows. Editable columns must exist and cannot include the key column. Without key, selection/edits use row positions with a warning; declare key to keep them attached when rows move. Edits are saved only with both key= and name=<a name unique in the post: a lowercase letter, then up to 39 lowercase letters, digits or hyphens>.",
        "```table version=1\nitem,value\nA,1\n```",
    ),
    (
        "timeline",
        "Optional title, when=<date column> (default date), what=<event column> (default event), until=<end date column>, group=<lane column>, detail=<detail column>, id=<unique key column>, parents=<dependency column>. Body: CSV header and events with nonempty dates/labels; dates YYYY-MM-DD, YYYY-MM, YYYY or YYYY-MM-DDTHH:MM. End cannot precede start. parents requires id; prerequisite ids separated by semicolons or CSV-quoted commas must resolve, cannot name the event itself, and cannot form cycles.",
        "```timeline version=1\ndate,event\n2026-01-01,Start\n```",
    ),
    (
        "diagram",
        "Optional title, direction=down|right, groups=<comma-separated lane order>, view=flow|git. Body: unique nodes id: \"Label\" followed by optional kind=start|step|decision|end|note|commit, group, detail, date, author, tag; edges a -> b \"optional label\" must name declared nodes; # comments allowed. Git view forbids cycles.",
        "```diagram version=1\na: \"Start\"\nb: \"Finish\"\na -> b\n```",
    ),
    (
        "pad",
        "Optional title, name=<a name unique in the post: a lowercase letter, then up to 39 lowercase letters, digits or hyphens; without it the text typed is not saved>, source=none|conversation|refs, refs=<items>. Body: starting text, possibly empty. source=refs requires refs; refs allowed only with source=refs. Source scope is displayed, never resolved or enforced.",
        "```pad version=1 name=draft\nDraft text\n```",
    ),
    (
        "ref",
        "Optional id=<reference>, presentation=compact|expanded, title, via=<helper session written by Mentis>. Body: one reference per line, optional leading - or *; at least one id/body reference required. Use real ent-/def- references found with tools; never invent ids. The example id below illustrates syntax only: replace it with an existing reference. Scheme references need a registered provider to resolve.",
        "```ref version=1 id=ent-123456789abc\n```",
    ),
    (
        "panel",
        "Optional title, arrange=stack|side-by-side. Body: ordinary Markdown and nested renderable fences. Use four backticks outside three-backtick children (or an outer fence longer than every inner run).",
        "````panel version=1\n```checklist version=1 name=panel-checks\n- [ ] Check the result\n```\n````",
    ),
    (
        "timer",
        "Optional title, name=<a name unique in the post: a lowercase letter, then up to 39 lowercase letters, digits or hyphens; without it no runs are kept>, box=<a time box: 25m, 2h or 1h30m, 1m to 12h>, break=<the break after each box, written like box=; requires box=>, about=\"<one or more Topic, Conversation or post ids, comma-separated: ent-..., ent-...; what the time is spent on>\". Body: empty. A malformed about= id is an error; one Mentis does not hold is a warning and is shown as unresolved. Each person's starts and stops are kept by Mentis in their own ledger. A timer is named exactly as ent-<post>#<name> (its post id, #, its name=). You may start or stop a timer only when the owner explicitly asked you to, never by yourself: the request your run carries must be the owner's, still open, and name that timer exactly as ent-<post>#<name>; a bare word such as its name does not count, and the permission ends with your run. The timer tool refuses anything less, and it reads time spent on a Topic, Conversation or post (about=) without marking anything.",
        "```timer version=1 name=focus title=\"Deep work\" box=25m break=5m\n```",
    ),
];
