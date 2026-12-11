"""Fluid Workspace: its own API under `/fluid/api`, beside production's.

STAGES F0 AND F1 ARE READ-ONLY (F1: a post's Markdown objects, addressed:
`mentis.fluid.objects`), and every route in this module is a GET. F2 WRITES,
in `mentis.fluid.commands` only: a post, and addressing one, through the same
domain-level write operations production uses
(`mentis.conversation.posting`) -- never by calling production's HTTP routes.
Any other POST is refused before anything is read. F4a READS THE HOME AND
WORK (`mentis.fluid.home`: Needs you, Work, Activity, the briefing, For you,
work and runs by id) and keeps ARRANGEMENTS beside the record
(`mentis.fluid.arrangements`, saved through the command door). F5 reads the
stream of every post and a client's selection (`collections/stream`,
`collections/selection`), and what asks the owner in each listed
Conversation. A post's ANNOTATIONS -- its anchors, reactions, anchored
replies and deep dives -- are read by `mentis.fluid.anchored`, and the
toolbar's acts that make them are commands.

MOUNTED BY ONE PREFIX CHECK in the existing handler: a path under `/fluid/api/`
is handed here after the same Host check and `X-Mentis-Client` check every
JSON route has, and before production's `_api` / `_routes` are reached. Every
other path takes exactly the code path it took before.

The read model is `mentis.fluid.read`; this module only maps a request onto
it and says how it went.
"""
from __future__ import annotations

import urllib.parse

from mentis.spine.store import beside_writer_refused, reading_beside_writer

from . import anchored as _annotations
from . import arrangements as _arrangements
from . import home as _home
from . import latest as _latest
from . import objects as _objects
from . import read as _read
from . import search as _search
from . import workspace_manifest as _workspaces

PREFIX = "/fluid/api/"


def route(st, path: str, query: dict) -> dict:
    """The answer to one Fluid GET. Raises `read.BadRequest` (400) or
    `read.NotFound` (404)."""
    corpus, cv = st.corpus, st.cv

    def one(name, default=None):
        got = query.get(name)
        return got[0] if got else default

    rest = path[len(PREFIX):].rstrip("/")
    # EACH COLLECTION SAYS THE CHANGE CURSOR IT WAS READ AT, taken BEFORE the
    # read, so a change landing during it is reported again rather than lost.
    at = _read.change_cursor(corpus.advance())
    if rest == "posts":
        out = _read.posts(corpus, _read._ids(one("ids")), cv)
        # F6, ADDITIVE AND ASKED FOR: `&thread=1` adds each post's whole
        # thread -- its count and what This post shows for it -- and
        # changes nothing else in the answer.
        if one("thread") == "1":
            _objects.thread_summaries(corpus, out["posts"])
        return out
    if rest == "conversation-deletion":
        # WHETHER PERMANENT DELETION IS AVAILABLE, and why not: read, never
        # decided here (`Conversations.PERMANENT_DELETION`)
        from mentis.conversation import PERMANENT_DELETION
        return dict(PERMANENT_DELETION)
    if rest.startswith("conversations/") and rest.count("/") == 2 and             rest.rsplit("/", 1)[1] in ("deletion-impact", "tombstone"):
        # PERMANENT DELETION (`conversation.erasure`): what it would do, and
        # what is left once done
        from mentis.conversation import erasure as _erasure
        cid, what = rest.split("/")[1:]
        if what == "deletion-impact":
            return _erasure.impact(cv, cid)
        got = _erasure.tombstone(cv, cid)
        if got is None:
            raise _read.NotFound(cid)
        return got
    if rest == "conversations":
        if one("state") == "deleted":
            # TOMBSTONES: id, when made, when and by whom deleted, counts --
            # never a name
            from mentis.conversation import erasure as _erasure
            gone = _erasure.deleted(cv)          # once per request
            rows = [_erasure.tombstone(cv, c, with_records=False, known=gone)
                    for c in sorted(gone, key=lambda k: (
                        -(gone[k]["at"] or 0), k))]
            return {"conversations": rows, "total": len(rows),
                    "state": "deleted", "key": "conversations", "cursor": at}
        if one("ids"):
            return _read.conversations(corpus, cv, _read._ids(one("ids")),
                                       agents=st.agents)
        if one("activity"):
            out = _read.conversation_list(
                corpus, cv, _read._limit(one("limit"), _read.LIST,
                                         _read.LIST_MAX),
                after=one("cursor"), q=one("q"), agents=st.agents,
                state=one("state") or None)
            return {**out, "key": "conversations", "cursor": at}
        raise _read.BadRequest("ask for ?ids=<id>,<id> or ?activity=1")
    if rest == "collections/conversation":
        if not one("id"):
            raise _read.BadRequest("name the conversation: ?id=<id>")
        out = _read.conversation_collection(
            corpus, one("id"), before=one("before"), after=one("after"),
            limit=_read._limit(one("limit"), _read.PAGE, _read.PAGE_MAX),
            shape=one("shape", "threads"), start=one("from"),
            topic=one("topic") or None, cv=cv)
        return {**out, "cursor": at}
    if rest == "search":
        if not one("conversation"):
            raise _read.BadRequest(
                "name the conversation: ?conversation=<id>")
        return _search.conversation(
            corpus, one("conversation"), one("q"), before=one("before"),
            limit=_read._limit(one("limit"), _read.PAGE, _read.PAGE_MAX))
    if rest == "collections/thread":
        if not one("root"):
            raise _read.BadRequest("name the post: ?root=<id>")
        out = _read.thread_collection(
            corpus, one("root"), before=one("before"), after=one("after"),
            limit=_read._limit(one("limit"), _read.PAGE, _read.PAGE_MAX),
            start=one("from"))
        return {**out, "cursor": at}
    if rest == "collections/stream":
        out = _read.stream_collection(
            corpus, before=one("before"), after=one("after"),
            limit=_read._limit(one("limit"), _read.STREAM_PAGE,
                               _read.PAGE_MAX), start=one("from"))
        return {**out, "cursor": at}
    if rest == "collections/selection":
        return {**_read.selection(corpus, _read._ids(one("ids"))),
                "cursor": at}
    if rest == "changes":
        out = _read.changes(corpus, cv, one("since"))
        if one("threads") == "1":
            _read.thread_roots(corpus, out)
        return out
    if rest == "objects":
        # F6, ADDITIVE: many posts' listings in one read (`posts=`), and a
        # post's with its whole thread's (`thread=`); `post=` is unchanged.
        if "conversation" in query:
            if not one("conversation"):
                raise _read.BadRequest(
                    "name the conversation: ?conversation=<id>")
            return {**_objects.conversation_objects(
                corpus, one("conversation"), before=one("before"),
                limit=_read._limit(one("limit"), _read.PAGE,
                                   _read.PAGE_MAX)),
                    "cursor": at}
        if "posts" in query:
            return {**_objects.posts_objects(
                corpus, _read._ids(one("posts"), name="posts")), "cursor": at}
        if "thread" in query:
            if not one("thread"):
                raise _read.BadRequest("name the post: ?thread=<root id>")
            return {**_objects.thread_objects(corpus, one("thread")),
                    "cursor": at}
        if not one("post"):
            raise _read.BadRequest("name the post: ?post=<root id>")
        return {**_objects.post_objects(corpus, one("post"), one("version")),
                "cursor": at}
    # W4, ADDITIVE: what a post's object references name now -- each
    # resolves, with its current live object, or says why not; never a
    # substitute (`mentis.conversation.objectref`). `?post=` reads every one
    # on a post; `?ref=&key=[&exact=]` asks of one part before it is sent.
    if rest == "object-refs":
        from mentis.conversation import objectref
        if one("post"):
            return {**objectref.resolve_post(corpus, one("post")),
                    "cursor": at}
        if one("ref") and one("key"):
            return {**objectref.resolve(corpus, {
                "type": objectref.PART, "ref": one("ref"), "key": one("key"),
                "exact": one("exact")}), "cursor": at}
        raise _read.BadRequest("name the post: ?post=<id>, or one reference:"
                               " ?ref=<post>&key=<key>[&exact=<address>]")
    # F6, ADDITIVE: a document attachment's words, at most what is drawn.
    if rest == "document":
        if not one("ref"):
            raise _read.BadRequest("name the document: ?ref=<artifact ref>")
        return _objects.document_text(corpus, one("ref"))
    if rest == "participants":
        return _read.participants(cv, q=one("q"),
                                  limit=_read._limit(one("limit"), _read.LIST,
                                                     _read.LIST_MAX),
                                  runtimes=one("runtimes") == "1",
                                  offset=_read._offset(one("offset")))
    # STAGE 1c, ADDITIVE: what a notification says of somewhere else -- a
    # Conversation's current name, a Topic's, a Participant's alias -- by id,
    # in one bounded read, rather than the whole Conversation for its name.
    if rest == "names":
        return _read.names(corpus, _read._ids(one("ids")))
    # THE `#` PALETTE'S FIRST ANSWER (Stage 1a): Topic names only, so the
    # Topic rows and "Create topic" never wait for `/api/references`.
    if rest == "topics":
        return _read.topics(cv, q=one("q"),
                            limit=_read._limit(one("limit"), _read.LIST,
                                               _read.LIST_MAX))
    # WHAT THE COMPOSER'S USE PANEL READS (F3), from the same functions
    # production's `/api/governed` and `/api/governance/authoring` answer
    # with, so the two doors give the same content.
    if rest == "governed":
        from mentis.conversation.register import governed
        return governed(st.brain, kind=one("kind"), q=one("q"),
                        state=one("state"), limit=one("limit"),
                        cursor=one("cursor"))
    if rest == "governance/authoring":
        from mentis.web.governance_ui import authoring_listing
        return authoring_listing(corpus)
    # HOME AND WORK (F4a, `mentis.fluid.home`): production's Brain Home
    # meaning, in Fluid's shape -- collections of ids, entities by id.
    page = lambda: _read._limit(one("limit"), _home.PAGE,       # noqa: E731
                                _home.PAGE_MAX)
    if rest == "home/needs-you":
        return _home.needs_you(st, before=one("before"), limit=page(), at=at)
    if rest == "home/work":
        # From the one kept model (`read_model.work_items`): nothing is
        # projected for this read, so nothing is shared between asks either.
        return _home.work_collection(st, state=one("state", "all"),
                                     before=one("before"), limit=page(), at=at)
    if rest == "home/activity":
        return _home.activity(st, limit=page(), at=at)
    if rest == "home/briefing":
        return _home.briefing(st, period=one("period"), day=one("date"),
                              limit=page(), at=at)
    if rest == "home/for-you":
        return _home.for_you(st, before=one("before"), limit=page(), at=at)
    # #576, ADDITIVE: what on one post or its thread needs the owner, and
    # those requests by id -- Needs you's rule, scoped to a post.
    # P11: what asks the owner, one item per form, as the bell counts it.
    if rest == "needs-you/items":
        return _home.needs_you_items(st, at=at)
    # INSPECT BEFORE DECIDING, ADDITIVE (`mentis.fluid.inspect`): what each
    # of these requests is about -- its subject, its evidence and everything
    # its words name, each by its exact id -- or why that cannot be read.
    if rest == "needs-you/brain":
        # WHICH BRAIN THIS SERVER SERVES, as Quiet Chat binds a page to it and names it back on
        # every write (`X-Mentis-Brain`): its id and instance fingerprint, never where it is.
        from . import inspect as _inspect
        return {"brain": _inspect.brain_of(st.corpus)}
    if rest == "needs-you/decisions":
        # A DECISION FORM AND THE BRAIN IT IS FROM, IN ONE ANSWER: exactly what `decisions`
        # answers, read by this server from the Brain it names beside it. Quiet Chat draws a
        # form only from this, so a form shown and the Brain the page names on its answer are
        # the same Brain by construction, never two reads apart.
        from . import inspect as _inspect
        from mentis.web import decisions_read
        brain = _inspect.brain_of(st.corpus)
        if one("ids"):
            return {**decisions_read(st, ids=_read._ids(one("ids"))), "brain": brain, "cursor": at}
        if not one("post"):
            raise _read.BadRequest("name the post: ?post=<id>, or ?ids=")
        got = decisions_read(st, post=one("post"))
        if got is None:
            raise _read.NotFound(one("post"))
        return {**got, "brain": brain, "cursor": at}
    if rest == "result-ref":
        # One exact launch reference, through the existing owner read door and
        # the same resolver as Work/Needs You. No Work association is invented.
        from . import inspect as _inspect
        refs = _read._ids(one("ref"), name="ref")
        if len(refs) != 1:
            raise _read.BadRequest("name one reference: ?ref=<id>")
        return {"inspection": _inspect._Resolver(st).of(refs[0]),
                "brain": _inspect.brain_of(corpus), "cursor": at}
    if rest == "needs-you/about":
        from . import inspect as _inspect
        if one("items") == "1":
            # THE LIST AND WHAT EACH ITEM IS ABOUT, IN ONE ANSWER OF ONE BRAIN: Quiet
            # Chat's Needs you draws both from this, so a list can never sit beside
            # another Brain's details (a deployment or restore on the same address
            # keeps the same ids). The list is `needs-you/items` exactly; each item
            # is read by its first ask, as the page reads it.
            listed = _home.needs_you_items(st, at=at)
            asks = [((it.get("asks") or []) or [it.get("key")])[0] for it in (listed.get("items") or [])]
            told = _inspect.about(st, [a for a in asks if a])
            return {**listed, "about": told["about"], "brain": told["brain"], "cursor": at}
        return {**_inspect.about(st, _read._ids(one("ids"))), "cursor": at}
    if rest == "needs-you":
        if one("ids"):
            return _home.asks(st, _read._ids(one("ids")))
        if not one("post"):
            raise _read.BadRequest("name the post: ?post=<id>, or ?ids=")
        return _home.needs_you_on(st, one("post"), at=at)
    # ANNOTATIONS, ADDITIVE (`mentis.fluid.anchored`): a post's anchors
    # as production's turn read draws them, with each one's reaction history.
    if rest.startswith("posts/") and rest.endswith("/anchors") \
            and rest.count("/") == 2:
        return {**_annotations.of_post(cv, rest.split("/")[1]), "cursor": at}
    if rest == "anchors":
        return {**_annotations.of_posts(
            cv, _read._ids(one("posts"), name="posts")), "cursor": at}
    # WHAT IS FILLED IN (forms build P3, `mentis.conversation.responses`):
    # a post's sets, one set as it stands -- answers, own words and
    # interpretations -- a field's or the own words' history, and the
    # accounting of the own words.
    if rest == "response-sets" or rest.startswith("response-sets/"):
        return response_sets(st, rest, one, at)
    # DECISIONS, DRAWN AS ONE FORM IN EVERY VIEW (forms build P9): every
    # ask on a post, or these asks by id (a form on no post yet).
    if rest == "decisions":
        from mentis.web import decisions_read
        if one("ids"):
            return {**decisions_read(st, ids=_read._ids(one("ids"))),
                    "cursor": at}
        if not one("post"):
            raise _read.BadRequest("name the post: ?post=<id>, or ?ids=")
        got = decisions_read(st, post=one("post"))
        if got is None:
            raise _read.NotFound(one("post"))
        return {**got, "cursor": at}
    if rest == "latest":
        # The newest posts, replies included, each with its thread's top
        # (`mentis.fluid.latest`): what Fluid's Latest opens.
        # Agent work is left out unless `?agent_work=1` asks for it.
        return {**_latest.latest(
            corpus, conversation=one("conversation") or None,
            limit=_read._limit(one("limit"), _latest.LIMIT,
                               _latest.LIMIT_MAX), cv=cv,
            agent_work=(one("agent_work") or "") in ("1", "true", "yes")),
            "cursor": at}
    if rest == "work":
        return _home.work(st, _read._ids(one("ids")),
                          lineage=one("lineage") in ("1", "true"))
    if rest == "runs":
        return _home.runs(st, _read._ids(one("ids")))
    if rest.startswith("magnets/") and rest.count("/") == 2 and rest.endswith("/collection"):
        from mentis.magnet.collection import read as collection
        return collection(st, rest.split("/")[1], batch=one("batch"), digest=one("digest"))
    if (rest.startswith("magnets/") and rest.count("/") == 3
            and rest.endswith("/collection/history")):
        from mentis.magnet.collection import history as collection_history
        return collection_history(st, rest.split("/")[1], limit=one("limit", "20"), cursor=one("cursor"))
    if (rest.startswith("magnets/") and rest.count("/") == 3
            and rest.endswith("/collection/new")):
        from mentis.magnet.collection import new_since
        if not one("since"):
            raise _read.BadRequest("since=<adm-ref> names the collection batch last shown")
        return new_since(st, rest.split("/")[1], since=one("since"))
    bits = rest.split("/")
    if len(bits) >= 3 and bits[0] == "magnets" and bits[2] == "perspectives":
        from mentis.magnet.perspectives import route_read
        return route_read(st, bits[1], bits[3:], one)
    if rest == "magnets":
        # DEFINITIONS ARE THE CATALOGUE.  Arrangements only place or hold one,
        # so management must not begin by choosing a Conversation arrangement.
        import mentis.magnet as _magnets
        configs, unreadable = _magnets.definitions(corpus.root)

        def name_of(config):
            # THE MAGNET'S OWN NAME WINS, and is said as it was written: it is
            # kept in the definition (`identity.name`), so it does not depend on
            # which arrangement happens to draw the Magnet, and it needs no
            # "(Magnet)" to tell it apart from a source Conversation's name.
            own = (config.get("identity") or {}).get("name")
            if isinstance(own, str) and own.strip():
                return own.strip()
            sources = config.get("sources") or []
            operations = (config.get("processing") or {}).get("operations") or []
            told = [
                _arrangements.zone_name(corpus.root, config["id"]),
                (cv.conversation_name(sources[0]["conversation"])
                 if len(sources) == 1 and sources[0].get("kind") == "conversation"
                 else None),
                (operations[0].get("name") if len(operations) == 1 else None),
            ]
            for name in told:
                if isinstance(name, str) and name.strip():
                    return f"{name.strip()} (Magnet)"
            return f"Magnet {config['id']}"

        rows = [{"id": config["id"], "name": name_of(config),
                 "config": config} for config in configs]
        rows.extend({"id": mid, "name": f"Magnet {mid}", "reason": reason}
                    for mid, reason in unreadable.items())
        rows.sort(key=lambda row: (row["name"].casefold(), row["id"]))
        return {"magnets": rows, "total": len(rows), "cursor": at}
    if rest.startswith("arrangements/"):
        return arrangement_of(st, rest[len("arrangements/"):])
    if rest == "workspaces":
        return {"workspaces": _workspaces.workspaces(st.corpus.root)}
    if rest.startswith("workspaces/") and rest.count("/") == 1:
        return workspace_of(st, rest[len("workspaces/"):])
    if rest == "layouts":
        return _arrangements.layouts(st.corpus.root)
    if rest == "settings":
        from . import settings as _settings
        return _settings.settings(st.corpus.root)
    if rest.startswith("objects/"):
        # ONE PERCENT-ENCODED SEGMENT: the key in it holds `/` and spaces.
        address = urllib.parse.unquote(rest[len("objects/"):])
        return {**_objects.one_object(corpus, address, one("format", "json")),
                "cursor": at}
    raise _read.NotFound(path)


def response_sets(st, rest, one, at) -> dict:
    """`GET /fluid/api/response-sets?post=<id>`, `.../<id>`,
    `.../<id>/history?field=<id>` (or `?words=1`), `.../<id>/accounting`.
    A set the record does not hold is 404, saying so.

    THE POST'S LIST ALSO SAYS WHAT THE SCREEN DRAWS AROUND IT (P5a): `you`,
    the owner these routes act as, so a value somebody else set can be told
    apart; the post's `author`, whom Send back hands to; and on each set
    `awaited`, whether work declared it waits for it (`request_input`), so
    a ready set can say it was handed to that agent."""
    from mentis.conversation import responses
    from mentis.conversation.versions import Refused
    cv = st.cv
    bits = rest.split("/")
    try:
        if len(bits) == 1:
            from mentis.conversation.owner import _owner
            from mentis.web.inputs import waits_for
            if not one("post"):
                raise _read.BadRequest("name the post: ?post=<id>")
            sets = responses.sets_on(cv, one("post"))
            root = responses.post_root(cv.corpus, one("post"))
            author = cv.corpus.read([root])[0].get("attributed_to")
            return {"post": root, "you": _owner(cv), "author": author,
                    "author_alias": cv.alias(author) if author else None,
                    "sets": [{**responses.state(cv, s["id"]),
                              "awaited": bool(waits_for(cv, s["id"]))}
                             for s in sets],
                    "cursor": at}
        sid, tail = bits[1], "/".join(bits[2:])
        if tail == "":
            return {**responses.state(cv, sid), "cursor": at}
        if tail == "history":
            if one("words") == "1":
                return {"set": sid, "words": responses.words_history(
                    cv, sid, by=one("by")), "cursor": at}
            if not one("field"):
                raise _read.BadRequest("name the field: ?field=<id>, or "
                                       "?words=1 for the own words")
            return {"set": sid, "field": one("field"),
                    "history": responses.field_history(cv, sid, one("field")),
                    "cursor": at}
        if tail == "accounting":
            return {**responses.accounting(cv, sid), "cursor": at}
    except Refused as refused:
        raise _objects.Unresolved(sid if len(bits) > 1 else one("post"),
                                  refused.refusal.get("error"))
    except (IndexError, KeyError):
        raise _objects.Unresolved(one("post"), "the record holds no such post")
    raise _read.NotFound(rest)


def workspace_of(st, wid: str) -> dict:
    """`GET /fluid/api/workspaces/<id>`: a workspace there is. One that isn't raises
    what `commands.workspace_refused` answers."""
    try:
        return {"id": wid, "manifest": _workspaces.held(st.corpus.root, wid)}
    except _workspaces.Refused as exc:
        raise _read.BadRequest(str(exc))


def arrangement_key(st, key: str) -> str:
    """`home`, a workspace there is (`workspace_manifest.held`, which raises when
    there is none, as `workspace_of`), or a Conversation the record holds under its
    own id -- not a rename's later version, which is that Conversation. Raises
    BadRequest."""
    try:
        _arrangements.check_key(key)
    except _arrangements.Refused as exc:
        raise _read.BadRequest(str(exc))
    if key == _arrangements.HOME:
        return key
    if _arrangements.is_workspace_key(key):
        _workspaces.held(st.corpus.root, key)
        return key
    got = st.corpus.read([key])
    if not got or not _read._is_conversation(got[0]) \
            or _read._later_versions(st.corpus, [key]):
        raise _read.BadRequest(f"not a conversation: {key!r}; an "
                               "arrangement is the Home's, a workspace's or a "
                               "Conversation's")
    return key


def arrangement_of(st, key: str) -> dict:
    """`GET /fluid/api/arrangements/<key>`."""
    key = arrangement_key(st, key)
    try:
        return _arrangements.arrangement(st.corpus.root, key)
    except _arrangements.Refused as exc:
        raise _read.BadRequest(str(exc))


from mentis.conversation.versions import Refused as _Refused  # noqa: E402


def handle_get(handler, parsed) -> None:
    """Answer one GET under `/fluid/api/` on the production handler.

    READ BESIDE THE WRITER, as production GETs are (`_Handler._api`): nothing
    here writes, and if anything inside were refused a write the answer is
    void and read again outside the scope, every read under the lock."""
    from mentis.worker import CAPABILITY_HEADER
    from mentis.magnet.collection import UnreadableCollection
    # A DOCUMENT'S WORDS ARE A FILE'S CONTENTS: every answer on that route --
    # refusals included -- carries the artifact routes' serving protections
    # (nosniff, sandbox CSP, CORP same-origin, no referrer).
    send = (handler._artifact_send
            if parsed.path[len(PREFIX):].rstrip("/") == "document"
            else handler._send)
    if handler.headers.get(CAPABILITY_HEADER):
        return send(403, {"error": "a worker grant authorises "
                                            "/api/worker and nothing else; what only the owner does is listed by `orient` as owner_only",
                                   "kind": "PermissionError",
                                   "asked_for": parsed.path})
    st = handler.state
    query = urllib.parse.parse_qs(parsed.query)
    if "/magnets/" in parsed.path and parsed.path.rstrip("/").endswith("/collection"):
        # A requested empty selector must refuse, never silently become latest.
        blank = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
        for name in ("batch", "digest"):
            if name in blank:
                query[name] = blank[name]
    # F6's `objects?posts=` and `?thread=` asked EMPTY are questions about
    # them, and are answered so -- not as a missing `?post=`.
    if parsed.path.rstrip("/").endswith("/objects"):
        blank = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
        for name in ("posts", "thread"):
            if name in blank and name not in query:
                query[name] = [""]
    # THE READS EVERY OPEN VIEW POLLS, answered again while nothing they read
    # has moved (`mentis.web._POLLED`, keyed by what `/api/pulse` compares).
    from mentis.web import _POLLED, _polled_key
    memo_key = _polled_key(st, parsed.path, query)
    kept = _POLLED.get(memo_key) if memo_key else None
    try:
        if kept is not None:
            result = kept
        else:
            try:
                with reading_beside_writer(), st.cv.reading():
                    result = route(st, parsed.path, query)
            except (_read.BadRequest, _read.NotFound, _objects.Unresolved,
                    _Refused,
                    _workspaces.NotFound, _workspaces.Gone,
                    _workspaces.Unreadable):
                raise
            except Exception:                             # noqa: BLE001
                if not beside_writer_refused():
                    raise
            if beside_writer_refused():
                with st.cv.reading():
                    result = route(st, parsed.path, query)
            if (memo_key and isinstance(result, dict)
                    and not getattr(st.corpus, "uncommitted", False)
                    and _polled_key(st, parsed.path, query) == memo_key):
                _POLLED.put(memo_key, result)
    except _read.BadRequest as exc:
        return send(400, {"error": str(exc), "kind": "BadRequest"})
    except UnreadableCollection as exc:
        return send(422, {"error": str(exc), "kind": "Unreadable", "refused": True})
    except _Refused as exc:
        # a read the record refuses as asked (`deletion-impact` outside Trash)
        return send(409 if exc.refusal.get("code") == "not-in-trash" else 422,
                    {**exc.refusal, "refused": True})
    except _read.NotFound:
        return send(404, {"error": "no such Fluid surface",
                          "path": parsed.path})
    except _objects.Unresolved as exc:
        return send(404, exc.payload)
    except (_workspaces.NotFound, _workspaces.Gone,
            _workspaces.Unreadable) as exc:
        from .commands import workspace_refused
        status, out, _ = workspace_refused(exc)
        return send(status, out)
    except Exception as exc:                              # noqa: BLE001
        return send(500, {"error": str(exc),
                          "kind": type(exc).__name__})
    return send(200, result)
