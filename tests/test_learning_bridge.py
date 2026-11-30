"""`POST /private/learning`: a run the Rust front dispatched has ended, and Python is asked the
question every run's end asks (`web._learn_privately`, `operational.learning.after_run`). A
bridge, retired when that reading is native.

A real server on a seeded Brain, started as a front starts it (a boot secret in its environment).
"""

from __future__ import annotations

import os
import subprocess
import sys
import time

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import text
from tests.test_session_grant_adoption import SECRET, _free_port, _http

PATH = "/private/learning"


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


def _opened(root, request):
    corpus = open_corpus(str(root))
    try:
        cv = brain(corpus).conversations
        return [a for a in cv.history(caused_by=request)
                if a["act"] == "learning-evaluation-opened"]
    finally:
        corpus.close()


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
        secret = {"X-Mentis-Boot-Secret": SECRET}
        ask = {"expectation": request, "execution": None}
        # Only for the front that started it, and only a run's end.
        assert _http(port, "POST", PATH, ask)[0] == 403
        assert _http(port, "GET", PATH, None, secret)[0] == 404
        assert _http(port, "POST", PATH, {"expectation": ""}, secret)[0] == 400
        assert _opened(root, request) == []
        assert _http(port, "POST", PATH, ask, secret) == (200, b'{"ok": true}')
        for _ in range(300):
            if _opened(root, request):
                break
            time.sleep(0.1)
        opened = _opened(root, request)
        assert [a["detail"]["signal"] for a in opened] == ["repeated-failure"]
        # Asked again about unchanged evidence, nothing further is opened.
        assert _http(port, "POST", PATH, ask, secret)[0] == 200
        time.sleep(1.0)
        assert len(_opened(root, request)) == 1
    finally:
        proc.kill()
        proc.wait(timeout=30)
