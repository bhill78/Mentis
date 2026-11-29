"""OPT-IN BOUNDED SERVICE RECOVERY (owner decision 2026-11-28).

The default stays `Restart=no`. Recovery is a drop-in the owner installs; it restarts a crash,
never an intentional stop, a refusal (3) or a Brain that can't be trusted (4); it is bounded and
ends in an observable failed state; an update never leaves a failed release to it.
"""
from __future__ import annotations

import pathlib
import sqlite3
import sys

import pytest

REPO = pathlib.Path(__file__).resolve().parents[1]
# The same module object `Moves` patches (test_linux_release loads it by path).
from tests.test_linux_release import Moves, ml  # noqa: E402

#: `Root.point` makes symlinks, which Windows refuses without a privilege (as test_linux_release).
posix_only = pytest.mark.skipif(sys.platform == "win32", reason="release symlinks are POSIX")

CONF = (REPO / "packaging" / "linux" / "recovery.conf").read_text(encoding="utf-8")
UNIT = (REPO / "packaging" / "linux" / "mentis@.service").read_text(encoding="utf-8")


def _settings(text, section):
    out, inside = {}, False
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("["):
            inside = line == f"[{section}]"
        elif inside and "=" in line and not line.startswith("#"):
            k, v = line.split("=", 1)
            out[k] = v
    return out


def test_the_default_unit_still_restarts_nothing():
    assert "\nRestart=no\n" in UNIT and "Restart=on-failure" not in UNIT


def test_the_drop_in_restarts_a_crash_and_never_a_refusal_or_an_untrusted_brain():
    service = _settings(CONF, "Service")
    assert service["Restart"] == "on-failure"           # exit 0 (an asked-for stop) is not a failure
    assert service["RestartPreventExitStatus"].split() == ["3", "4"]


def test_the_drop_in_is_bounded_and_its_delays_grow():
    unit, service = _settings(CONF, "Unit"), _settings(CONF, "Service")
    assert (unit["StartLimitIntervalSec"], unit["StartLimitBurst"]) == ("1800", "4")
    assert service["RestartSec"] == "10s" and service["RestartMaxDelaySec"] == "300s"
    assert int(service["RestartSteps"]) >= 2


def test_the_drop_in_records_every_start_and_stop():
    service = _settings(CONF, "Service")
    assert "recovery.log" in service["ExecStartPost"] and "recovery.log" in service["ExecStopPost"]
    # A record line that cannot be written never fails a start or a stop (review finding 2).
    assert service["ExecStartPost"].startswith("-") and service["ExecStopPost"].startswith("-")
    assert "$$SERVICE_RESULT" in service["ExecStopPost"] and "$$EXIT_STATUS" in service["ExecStopPost"]


def _install(tmp_path, monkeypatch, recovery):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    monkeypatch.setattr(ml, "systemctl", lambda *a, **k: None)
    a = type("A", (), dict(instance="lab", brain=str(tmp_path / "data" / "brain"), port=8790,
                           private_port=None, workspace=None, run_dir=None, env=[], enable=False,
                           recovery=recovery))
    ml.service_install(ml.Root(str(tmp_path / "install")), a)
    return ml.recovery_dropin("lab")


def test_recovery_is_off_unless_the_owner_installs_it_and_off_removes_it(tmp_path, monkeypatch):
    dropin = _install(tmp_path, monkeypatch, None)
    assert not dropin.exists(), "not installed by default"
    dropin = _install(tmp_path, monkeypatch, "bounded")
    assert dropin.read_text(encoding="utf-8") == CONF
    assert _install(tmp_path, monkeypatch, None).exists(), "a reinstall leaves the owner's choice"
    assert not _install(tmp_path, monkeypatch, "off").exists()


@posix_only
def test_with_recovery_on_a_release_that_crashes_after_answering_is_rolled_back(tmp_path,
                                                                               monkeypatch):
    m = Moves(tmp_path, monkeypatch)
    dropin = ml.recovery_dropin("lab")
    dropin.parent.mkdir(parents=True)
    dropin.write_text(CONF, encoding="utf-8")
    restarts = iter(["0", "1", "0", "0"])
    monkeypatch.setattr(ml, "unit_show", lambda unit: {"NRestarts": next(restarts),
                                                       "ActiveState": "active"})
    monkeypatch.setattr(ml.time, "sleep", lambda s: None)
    with pytest.raises(ml.Failed, match="switched back to r1"):
        ml.move(m.root, m.args(), "r2", migrate=True)
    assert m.root.current() == "r1"


@posix_only
def test_with_recovery_on_a_release_that_stays_up_is_kept(tmp_path, monkeypatch):
    m = Moves(tmp_path, monkeypatch)
    dropin = ml.recovery_dropin("lab")
    dropin.parent.mkdir(parents=True)
    dropin.write_text(CONF, encoding="utf-8")
    monkeypatch.setattr(ml, "unit_show", lambda unit: {"NRestarts": "0", "ActiveState": "active"})
    waited = []
    monkeypatch.setattr(ml.time, "sleep", waited.append)
    assert ml.move(m.root, m.args(), "r2", migrate=True) == 0
    assert waited == [ml.RECOVERY_SETTLE_S]


@posix_only
def test_without_recovery_an_update_does_not_wait(tmp_path, monkeypatch):
    m = Moves(tmp_path, monkeypatch)
    monkeypatch.setattr(ml.time, "sleep", lambda s: pytest.fail("waited without recovery"))
    assert ml.move(m.root, m.args(), "r2", migrate=True) == 0


# -- the Brain that can't be trusted has its own exit status ---------------------------------------

def test_what_counts_as_a_brain_that_cant_be_trusted():
    from mentis.spine.brainlock import BrainBusy
    from mentis.spine.erasure import LedgerDamaged
    from mentis.spine.migrations import BrainMissing, MigrationFailed
    from mentis.web import brain_untrusted
    assert brain_untrusted(MigrationFailed("verify_chain broke"))
    assert brain_untrusted(LedgerDamaged("x"))
    assert brain_untrusted(sqlite3.DatabaseError("database disk image is malformed"))
    assert not brain_untrusted(sqlite3.OperationalError("database is locked"))
    assert not brain_untrusted(sqlite3.ProgrammingError("Cannot operate on a closed database."))
    assert not brain_untrusted(sqlite3.IntegrityError("UNIQUE constraint failed"))
    assert not brain_untrusted(BrainBusy("served elsewhere"))
    assert not brain_untrusted(BrainMissing("no Brain"))
    assert not brain_untrusted(RuntimeError("a crash"))


@pytest.mark.parametrize("raised, status", [
    ("untrusted", 4), ("busy", 3), ("crash", None)])
def test_the_server_exits_4_for_an_untrusted_brain_3_for_a_refusal(monkeypatch, tmp_path,
                                                                    raised, status):
    import mentis.web as web
    from mentis.spine.brainlock import BrainBusy
    from mentis.spine.migrations import MigrationFailed
    errors = {"untrusted": MigrationFailed("integrity_check: bad"),
              "busy": BrainBusy("served elsewhere"), "crash": RuntimeError("boom")}

    def serve(*a, **k):
        raise errors[raised]

    monkeypatch.setattr(web, "serve", serve)
    monkeypatch.setattr(web, "_stop_on_sigterm", lambda: None)
    if status is None:
        with pytest.raises(RuntimeError):
            web.main([str(tmp_path)])
        return
    with pytest.raises(SystemExit) as got:
        web.main([str(tmp_path)])
    assert got.value.code == status
    assert web.EXIT_BRAIN_UNTRUSTED == 4


def test_the_launcher_passes_4_on_and_names_it():
    src = (REPO / "crates" / "mentis-server" / "src" / "bin" / "mentis-launch.rs").read_text(
        encoding="utf-8")
    assert "const EXIT_BRAIN_UNTRUSTED: i32 = 4;" in src
    assert "ExitCode::from(EXIT_BRAIN_UNTRUSTED as u8)" in src
    assert 'format!("exit status {EXIT_BRAIN_UNTRUSTED}")' in src
