"""Retained behaviour once tested only inside the retired permission suites (review of the
execution permission retirement, 2026-12-11). These are current: credential redaction of what a
run reports, the fixed secret-file rules sent to a runtime (kept pending the owner's decision,
docs/execution.md), and MARS's session report kept on a run while it works."""

from __future__ import annotations

import pytest

from mentis.execution.session_config import exact_secret_deny, hard_secret_files
from mentis.redaction import redact_call, redact_flag


# -- redaction (mentis/redaction.py; the Rust mirror is mars/redact.rs) -------------------------



@pytest.mark.parametrize("text,masked", [
    ("export OPENAI_API_KEY=abcdef1234567890", "export OPENAI_API_KEY=***"),
    ("GH_TOKEN=abc123def456 gh pr list", "GH_TOKEN=*** gh pr list"),
    ("$env:NPM_TOKEN='npm_abcdefabcdef1234567890'", "$env:NPM_TOKEN='***'"),
    ("set DB_PASSWORD=hunter2&& run", "set DB_PASSWORD=***&& run"),
    ("AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG", "AWS_SECRET_ACCESS_KEY=***"),
    ("curl -u bob:hunter2 https://x", "curl -u bob:*** https://x"),
    ("mysql -u root -phunter2", "mysql -u root -p***"),
    ("mysql --password=hunter2 db", "mysql --password=*** db"),
    ("curl -H 'Authorization: token ghx_short123'", "curl -H 'Authorization: token ***'"),
    ('curl -H "X-Api-Key: abc123" x', 'curl -H "X-Api-Key: ***" x'),
    ("Bearer abcdefgh123", "Bearer ***"),
    ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig", "***"),
    ("push glpat-abcdefghij1234567890 now", "push *** now"),
    ("git clone https://u:tok@github.com/x", "git clone https://u:***@github.com/x"),
    ("echo ghp_abcdefghijklmnopqrstuv1234", "echo ***"),
    ("key sk-ant-api03-abcdefghijklmnop", "key ***"),
    ("ConvertTo-SecureString 'P@ss' -AsPlainText", "ConvertTo-SecureString '***' -AsPlainText"),
])
def test_credentials_are_masked_and_nothing_else(text, masked):
    assert redact_flag(text) == (masked, True)


@pytest.mark.parametrize("text", [
    'git commit -m "fix auth: handle expiry"',
    "Select-String -Pattern 'password=' src",
    'python -c "auth=None; print(auth)"',
    "rg 'token: ' -n",
    'echo "unbalanced',
    "pytest -k test_password_reset",
    "grep -rn KEY= .",
    "def f(token): return token",
])
def test_ordinary_text_is_left_byte_identical(text):
    assert redact_flag(text) == (text, False)



def test_a_reported_call_is_marked_redacted_only_when_masked():
    assert redact_call({"id": "1", "title": "curl -u a:b x"}) == \
        {"id": "1", "title": "curl -u a:*** x", "redacted": True}
    assert redact_call({"id": "2", "title": "ls"}) == {"id": "2", "title": "ls"}


# -- the fixed secret-file rules (mentis/execution/session_config.py) ---------------------------

def test_the_secret_walk_is_bounded_and_says_so(tmp_path):
    for i in range(30):
        (tmp_path / f"f{i}.txt").write_text("x")
    (tmp_path / ".ENV").write_text("x")
    paths, complete = hard_secret_files([str(tmp_path)])
    assert paths == [str(tmp_path / ".ENV")] and complete
    _, complete = hard_secret_files([str(tmp_path)], limit=10)
    assert not complete


def test_a_secret_path_mars_cannot_take_exactly_is_left_out_and_said(tmp_path):
    """MARS refuses the whole agy `deny_read` list when one path holds a glob or group
    character (`proj (old)`), and the run would not start. Such a path is left out, and the
    cover is then not complete."""
    plain, odd = tmp_path / "proj", tmp_path / "proj (old)"
    for d in (plain, odd):
        d.mkdir()
        (d / ".env").write_text("x")
    paths, complete = exact_secret_deny([str(plain), str(odd)])
    assert paths == [str(plain / ".env")] and not complete
    paths, complete = exact_secret_deny([str(plain)])
    assert paths == [str(plain / ".env")] and complete


# -- MARS's session report, kept while the run works (mentis/core/service.py) -------------------

def test_mars_session_report_is_kept_on_the_run_as_its_session_opens():
    """`RunSpec.on_open`: the observation carries what MARS reported applying while the run
    works, not only after it ends."""
    from mentis.core.service import _opened_into
    obs: dict = {}
    _opened_into(obs)({"enforced_by": "client", "mode": "task"})
    assert obs["consent_applied"] == {"enforced_by": "client", "mode": "task"}
    assert obs["session_opened_at"] > 0
    assert _opened_into(None) is None
