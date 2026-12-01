"""The learning reading at a native run's end is the front's (`learning::after_run`, compared
with Python's in `crates/mentis-server/tests/native_learning.rs`): the bridge that asked Python
for it, `POST /private/learning`, is retired. What it was held to still holds here, of Python's
reading as the oracle and of a server started as a front starts it.

A real server on a seeded Brain, started with a boot secret in its environment.
"""

from __future__ import annotations

import os
import subprocess
import sys
import time

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import text
from mentis.operational import learning
from tests.test_session_grant_adoption import SECRET, _free_port, _http

RETIRED = "/private/learning"


def _twice_failed(root):
    """A request with two failed attempts: `repeated-failure`, observed in the record."""
    corpus = create_corpus(str(root))
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    c = cv.open_conversation("Failing", attributed_to=owner)
    for p in (owner, agent):
        cv.join(p, c, attributed_to=owner)
    turn = cv.say(c, owner, [text("Do the thing.")], addressed_to=[agent], written_by=owner)
    request = cv.expect(turn, of=agent, kind="result", by=owner)
    for n in (1, 2):
        cv.record_act(actor=agent, act="delivery-failed", conversation=c, turn=turn,
                      caused_by=request, because=f"attempt {n} failed",
                      detail={"stage": "handoff"})
    corpus.close()
    return request


def _opened(cv, request):
    return [a for a in cv.history(caused_by=request)
            if a["act"] == "learning-evaluation-opened"]


def test_a_native_runs_end_opens_the_evaluation_python_opens(tmp_path):
    root = tmp_path / "brain"
    request = _twice_failed(root)
    port = _free_port()
    env = {**os.environ, "MENTIS_BOOT_SECRET": SECRET, "PYTHONDONTWRITEBYTECODE": "1",
           "MENTIS_DISPATCH": "rust"}
    proc = subprocess.Popen(
        [sys.executable, "-m", "mentis.web", str(root), "--port", str(port),
         "--mars", "no-mars-here", "--workspace", str(tmp_path),
         "--answers-at", f"http://127.0.0.1:{_free_port()}"],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(300):
            try:
                if _http(port, "GET", "/api/server")[0] == 200:
                    break
            except OSError:
                time.sleep(0.1)
        else:
            raise AssertionError("the server did not answer")
        # Python no longer takes a run's end from the front, even with the boot secret.
        secret = {"X-Mentis-Boot-Secret": SECRET}
        asked = {"expectation": request, "execution": None}
        assert _http(port, "POST", RETIRED, asked, secret)[0] == 404
    finally:
        proc.kill()
        proc.wait(timeout=30)
    corpus = open_corpus(str(root))
    try:
        cv = brain(corpus).conversations
        assert _opened(cv, request) == []
        # The oracle the native reading is compared with: one evaluation, opened once.
        learning.consider(cv, request, trigger="run-ended")
        learning.consider(cv, request, trigger="run-ended")
        assert [a["detail"]["signal"] for a in _opened(cv, request)] == ["repeated-failure"]
    finally:
        corpus.close()
