"""Historical evidence is the original retained batch, never a live reconstruction."""
import hashlib
import json
import pathlib
import zipfile

import pytest

from mentis.magnet import activation as X, collection as C, schema
from mentis.spine import migrations
from mentis.fluid import read as fluid
from tests.test_magnet_activation import (
    MAGNET, World, artifact_of, define_from, ask_commit, ask_preflight, asked_body,
    built, world, record_size, send, JSON_HEADERS,
)

LEGACY = pathlib.Path(__file__).parent / "fixtures/magnet-conformance/legacy"


def test_authentic_prechange_brain_through_actual_collection_http(tmp_path):
    root = tmp_path / "legacy"
    with zipfile.ZipFile(LEGACY / "brain-12fecc01.zip") as archive:
        archive.extractall(root)
    # This fixture predates the current additive schema. A real server upgrade migrates it before
    # opening it for writes; do the same here so the retained batch is exercised through today's
    # actual HTTP path rather than weakening the writable-Brain gate.
    migrations.apply(str(root))
    receipt = json.loads((LEGACY / "receipt.json").read_text())
    assert receipt["baseline"] == "12fecc0172eaca0745fd0eeda3dba9a43d54df54"
    w = World(root)
    before = record_size(w)
    try:
        response = send(w.alone, f"/fluid/api/magnets/{MAGNET}/collection", JSON_HEADERS, b"", method="GET")
        assert response["status"] == 200, response
        got = json.loads(response["body"])
        assert got["activation"]["artifact"] == receipt["commit"]["body"]["artifact"]
        sources = got["page"]["sources"]
        assert len(sources) == 3
        assert [s["source"]["kind"] for s in sources] == ["conversation", "conversation", "file"]
        assert sources[-1]["source"] == {"kind": "file", "collection": "col-legacy"}
        assert sources[-1]["status"] == "unavailable" and sources[-1]["results"] == []
        assert all(s["key"] == schema.source_key(s["source"]) for s in sources)
        artifact = got["activation"]["artifact"]
        assert C.read(w.state, MAGNET, batch=artifact["ref"], digest=artifact["digest"]) == got
        assert C.history(w.state, MAGNET)["batches"] == [got["activation"]]
        # PART C: this historical definition names a whole collection and NO path, which this build
        # now runs instead of refusing with `file-choice-required`. What the lift must not touch is
        # the retained batch above -- and it does not: the record is append-only, so an old batch
        # still reads exactly as it was recorded, `unavailable` source and all, and a preflight on
        # the same definition still records nothing of its own.
        assert ask_preflight(w, asked_body(w, op="new-collect"))["state"] == "ready"
        assert X.file_choice(sources[-1]["source"]) == ("whole", None)
        assert record_size(w) == before
    finally:
        w.stop()
        w.corpus.close()


def commit(w, op):
    raw = artifact_of(w, op=op)
    define_from(w, raw)
    return ask_commit(w, raw)["body"]


def test_history_snapshot_pagination_and_explicit_old_batch(world):
    first, second, third = [commit(world, str(i)) for i in range(3)]
    page = C.history(world.state, MAGNET, limit=1)
    assert page["batches"][0]["post"] == third["post"]
    commit(world, "appended-later")
    next_page = C.history(world.state, MAGNET, limit=1, cursor=page["next"])
    assert next_page["batches"][0]["post"] == second["post"]
    last = C.history(world.state, MAGNET, limit=1, cursor=next_page["next"])
    assert last["batches"][0]["post"] == first["post"] and last["next"] is None
    artifact = first["artifact"]
    assert C.read(world.state, MAGNET, batch=artifact["ref"], digest=artifact["digest"])["activation"]["post"] == first["post"]
    with pytest.raises(C.UnreadableCollection):
        C.read(world.state, MAGNET, batch=artifact["ref"], digest="0" * 64)
    with pytest.raises(fluid.NotFound):
        C.read(world.state, MAGNET, batch="adm-000000000000", digest=artifact["digest"])


def test_collection_history_is_conversation_indexed_under_tenfold_unrelated_history(world):
    kept = commit(world, "indexed-history")
    cid = C._config(world.state, MAGNET).get("conversation")
    relevant = world.corpus._store._conn.execute(
        "SELECT count(*) FROM operational WHERE conversation=? AND act=?",
        (cid, X.MAGNET_EXTRACTED)).fetchone()[0]
    outside = world.cv.open_conversation("Unrelated collection history")
    for n in range(max(1, relevant * 10)):
        world.cv.record_act(actor=world.who, act=X.MAGNET_EXTRACTED, conversation=outside,
            detail={"magnet": f"mag-unrelated-{n}", "artifact": {}})

    seen = []
    conn = world.corpus._store._conn
    conn.set_trace_callback(seen.append)
    try:
        got = C.history(world.state, MAGNET)
    finally:
        conn.set_trace_callback(None)
    assert got["batches"] == [C.read(world.state, MAGNET)["activation"]]
    assert got["batches"][0]["artifact"] == kept["artifact"]

    scoped = [sql for sql in seen if sql.lstrip().upper().startswith("SELECT")
              and "FROM operational INDEXED BY idx_operational_conversation" in sql
              and "magnet-extracted" in sql]
    assert scoped, seen
    plans = [[row[3] for row in conn.execute("EXPLAIN QUERY PLAN " + sql)] for sql in scoped]
    assert all(any("idx_operational_conversation" in step for step in plan)
               for plan in plans), plans
    assert all(not any(step.startswith("SCAN operational") for step in plan)
               for plan in plans), plans


@pytest.mark.parametrize("kwargs", [{"limit":0}, {"limit":21}, {"limit":True},
    {"cursor":"mc1.mag-other.10.5"}, {"cursor":"broken"}, {"cursor":"mc1."+MAGNET+".10.12"}])
def test_history_bad_parameters_refuse(world, kwargs):
    commit(world, "initial")
    with pytest.raises(fluid.BadRequest):
        C.history(world.state, MAGNET, **kwargs)


def test_new_since_counts_only_rows_absent_from_the_earlier_batch(world):
    first = commit(world, "first")
    second = commit(world, "second")
    first_ref, second_ref = first["artifact"]["ref"], second["artifact"]["ref"]

    same = C.new_since(world.state, MAGNET, since=second_ref)
    assert same == {"magnet": MAGNET, "batch": second_ref, "new_count": 0, "new": []}

    from_first = C.new_since(world.state, MAGNET, since=first_ref)
    assert from_first["magnet"] == MAGNET and from_first["batch"] == second_ref
    first_rows = set(C.read(world.state, MAGNET, batch=first_ref, digest=first["artifact"]["digest"])["references"])
    second_rows = set(C.read(world.state, MAGNET, batch=second_ref, digest=second["artifact"]["digest"])["references"])
    assert set(from_first["new"]) == second_rows - first_rows
    assert from_first["new_count"] == len(from_first["new"])


def test_new_since_requires_a_real_earlier_batch(world):
    commit(world, "only")
    with pytest.raises(fluid.BadRequest):
        C.new_since(world.state, MAGNET, since="not-a-batch")
    with pytest.raises(fluid.NotFound):
        C.new_since(world.state, MAGNET, since="adm-000000000000")


def test_new_since_refuses_when_nothing_is_collected_yet(world):
    with pytest.raises(fluid.NotFound):
        C.new_since(world.state, MAGNET, since="adm-000000000000")


ODD = {"id": "ent-undigestib", "at": float("nan")}


def test_one_undigestible_row_refuses_itself_and_not_the_batch():
    """`opr-87b0f7e52098`: one odd row costs the batch nothing.

    A recorded batch can hold a non-finite number -- `json.loads` accepts `NaN`
    -- and that row has no exact content identity. It is left out on its own,
    exactly as a row with a shared id is, and every other row in the batch keeps
    the identity the new-item diff is computed from.
    """
    with pytest.raises(C.UndigestibleRow):
        C.row_digest(ODD)
    activation = {"artifact": {"ref": "adm-aaaaaaaaaaaa"}}
    page = {"sources": [{"results": [{"id": "ent-first11111"}, ODD, {"id": "ent-second1111"}]}]}
    refs = C.references(activation, page)
    assert set(refs) == {"ent-first11111", "ent-second1111"}
    assert all(len(v["digest"]) == 64 for v in refs.values())
    # Nothing else became undigestible, and nothing invented an identity for it.
    assert refs["ent-first11111"]["digest"] == C.row_digest({"id": "ent-first11111"})


def commit_with_rows(w, op, extra):
    """A later batch over a CHANGED source: the same collection plus `extra` rows."""
    def add(art):
        rows = art["page"]["sources"][0]["results"]
        first = rows[0]
        rows.extend({**first, "id": rid, "version": rid, "number": first["number"] + 10 + i}
                    for i, rid in enumerate(extra))
    raw = artifact_of(w, op=op, change=add)
    define_from(w, raw)
    return ask_commit(w, raw)["body"]


NEWLY = ["ent-000000000031", "ent-000000000032"]


def test_a_changed_source_reports_its_true_new_count(world):
    """Collecting twice over a changed source: the count is exactly what changed."""
    first = commit(world, "changed-first")
    commit_with_rows(world, "changed-second", NEWLY)
    got = C.new_since(world.state, MAGNET, since=first["artifact"]["ref"])
    assert got["new"] == sorted(NEWLY) and got["new_count"] == 2
    # And collecting again with nothing changed adds nothing new to that count.
    commit_with_rows(world, "changed-third", NEWLY)
    again = C.new_since(world.state, MAGNET, since=first["artifact"]["ref"])
    assert again["new"] == sorted(NEWLY) and again["new_count"] == 2


def test_an_undigestible_row_does_not_zero_the_new_count(world, monkeypatch):
    first = commit(world, "tolerant-first")
    commit_with_rows(world, "tolerant-second", NEWLY)
    odd, digest, raised = NEWLY[0], C.row_digest, []

    def one_row_refuses(row):
        if isinstance(row, dict) and row.get("id") == odd:
            raised.append(odd)
            raise C.UndigestibleRow("fixture: this row has no exact content identity")
        return digest(row)

    monkeypatch.setattr(C, "row_digest", one_row_refuses)
    tolerated = C.new_since(world.state, MAGNET, since=first["artifact"]["ref"])
    assert raised, "the fixture's row was never digested"
    # That row alone is gone: the rest of the batch still diffs, so the count is
    # one fewer -- not zero, and the read does not fail.
    assert tolerated["new"] == [NEWLY[1]] and tolerated["new_count"] == 1


@pytest.mark.parametrize("bound", [-1, True, 2**63, "10"])
def test_operational_sequence_bounds_are_checked(world, bound):
    with pytest.raises(ValueError):
        world.corpus.operational(before_seq=bound)
    with pytest.raises(ValueError):
        world.corpus.operational(through_seq=bound)


def test_history_verifies_only_the_bounded_page_and_rejects_corruption(world, monkeypatch):
    from mentis.spine import held
    answers = [commit(world, f"bounded-{i}") for i in range(3)]
    verify = X._verified
    verified = []
    def counted(*args, **kwargs):
        verified.append(1)
        return verify(*args, **kwargs)
    monkeypatch.setattr(X, "_verified", counted)
    before = record_size(world)
    page = C.history(world.state, MAGNET, limit=2)
    assert len(page["batches"]) == len(verified) == 2 and page["next"]
    assert record_size(world) == before
    held.path(world.root, answers[-1]["artifact"]["digest"]).write_bytes(b"corrupt")
    with pytest.raises(C.UnreadableCollection):
        C.history(world.state, MAGNET, limit=1)


# PART C lifted the exact-file-ONLY half of this gate: no `path` is the whole collection and a
# trailing `/` is a prefix, both of which now run (`tests/test_magnet_collection_activation.py`).
# What is still refused -- a blank, a traversal, a wildcard, a separator, an empty component -- is
# unchanged, and is what this still pins.
@pytest.mark.parametrize("path", ["", "../x", "/x", "x//y", "a/./b", "*.md", "x?", "x[1]", "C:/x", "x\\y"])
def test_a_file_choice_that_names_nothing_readable_is_new_execution_only(path):
    source = {"kind":"file", "collection":"col-test", "path": path}
    assert not X.runnable_files({"sources":[source]})
    assert X.runnable_files({"sources":[{"kind":"file", "collection":"col-test", "path":"exact/café.txt"}]})


def file_row():
    ref, digest = "adm-0123456789ab", "a" * 64
    source = {"kind":"file", "collection":"col-test", "path":"exact.txt"}
    return source, {"kind":"file", "id":ref, "version":ref, "conversation":None,
        "author":None, "at":1.0, "via":"held-source", "value":{
        "ref":ref, "digest":digest, "collection":"col-test", "path":"exact.txt", "text":"é",
        "offset":0, "end":2, "size":5, "acquired_at":1.0, "shortened":True,
        "omitted_bytes":3, "next_offset":2, "citation":f"{ref}@{digest[:12]}[0:2]"}}


@pytest.mark.parametrize("key,value", [("ref","ent-wrong"), ("digest","bad"), ("path","other"),
    ("offset",1), ("end",1), ("size",1), ("acquired_at",2.0), ("shortened",False),
    ("omitted_bytes",0), ("next_offset",None), ("citation","live"), ("text","\x00")])
def test_file_shape_is_pinned(key, value):
    source, row = file_row()
    X._verified_file(row, source, ValueError("bad"))
    row["value"][key] = value
    with pytest.raises(ValueError):
        X._verified_file(row, source, ValueError("bad"))


@pytest.mark.parametrize("field", ["kind", "version", "conversation", "author", "at"])
def test_five_keeps_still_mandatory_for_new_files(world, field):
    art = json.loads(artifact_of(world))
    source, row = file_row()
    definition = art["definition"]["value"]
    definition["sources"].append(source)
    art["page"]["sources"].append({"source":source, "key":schema.source_key(source),
        "summary":None, "status":"partial", "results":[row]})
    bad = ValueError("bad")
    X._verified_page(MAGNET, definition, art["page"], bad)
    del row[field]
    with pytest.raises(ValueError):
        X._verified_page(MAGNET, definition, art["page"], bad)


@pytest.mark.parametrize("damage", ["digest", "operation", "definition-digest", "home"])
def test_historical_digest_operation_definition_and_home_checks_remain(world, damage):
    art = json.loads(artifact_of(world))
    if damage == "operation":
        art["operation"]["op"] = "other"
    elif damage == "definition-digest":
        art["definition"]["sha256"] = "0" * 64
    elif damage == "home":
        art["page"]["sources"][0]["results"][0]["conversation"] = "ent-other"
    raw = json.dumps(art).encode()
    with pytest.raises(X._Stop):
        X._verified(world.state, MAGNET, raw,
            "0" * 64 if damage == "digest" else hashlib.sha256(raw).hexdigest(), X.MEDIA_TYPE)
