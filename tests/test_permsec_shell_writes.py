"""SECURITY (permsec, 2026-12-03): a shell command that writes outside the task's
workspaces is never inside the task, however the target is spelt -- redirects, writer
programs and their destinations, readers that write, a changed directory, escapes and
quotes, wrappers, Bash and PowerShell. The same cases are compared with the native
reader in `crates/mentis-server/tests/native_permissions.rs`."""

import os

import pytest

from mentis.operations import CATEGORIES, DEFAULT_CATEGORIES, describe

OUTSIDE = [
    ("bash", "echo x > ../plain.txt"),
    ("bash", "echo x > {other}/notes.txt"),
    ("bash", "ls 2> ../err.txt"),
    ("bash", "cargo test > ../log.txt"),
    ("bash", "cat <> ../rw.txt"),
    ("bash", "cp --target-directory={other} README.md"),
    ("bash", "cp -t{other} README.md"),
    ("bash", "env touch {other}/t"),
    ("bash", "env -i touch {other}/t"),
    ("bash", "env cat README.md > ../copy.txt"),
    ("bash", "GIT_DIR={other}/.git git commit -m x"),
    ("bash", "CARGO_TARGET_DIR=../target cargo build"),
    ("bash", "PATH=. ls"),
    ("bash", "env LD_PRELOAD=./x.so cat README.md"),
    ("bash", "awk 'BEGIN{print 1 > \"../awk.txt\"}'"),
    ("bash", "awk '{print | \"sh\"}' README.md"),
    ("bash", "awk -f prog.awk README.md"),
    ("bash", "sort -o ../sorted.txt README.md"),
    ("bash", "uniq README.md ../uniq.txt"),
    ("bash", "sed -n 'w ../sedw.txt' README.md"),
    ("bash", "sed '1e touch ../x' README.md"),
    ("bash", "sed -Ei 's/a/b/' ../x.txt"),
    ("bash", "sed --in-place=.bak 's/a/b/' ../x.txt"),
    ("bash", "find . -fprintf ../found.txt '%p'"),
    ("bash", "git diff --output=../diff.txt"),
    ("bash", "git --work-tree=../other checkout -- ."),
    ("bash", "git worktree add -b feature ../wt"),
    ("bash", "git init ../fresh"),
    ("bash", "cd $HOME && touch x"),
    ("bash", "cd; touch x"),
    ("bash", "cd -; touch x"),
    ("bash", "cd src/a/b; touch ../../x"),
    ("bash", "(cd src) && touch ../x"),
    ("bash", "true || cd src && touch ../x"),
    ("bash", "! cd src/missing && touch ../../x"),
    ("bash", "cd src/deep; for i in 1 2 3; do cd ..; done; touch x"),
    ("bash", "pushd src && popd && popd; touch x"),
    ("bash", "if false; then cd src; fi; touch ../x"),
    ("bash", "echo x > .\\./escape.txt"),
    ("bash", "touch \\.\\./t"),
    ("bash", "echo x > \"..\"/q.txt"),
    ("bash", "echo x > '..'/q.txt"),
    ("bash", "echo x > a*/../../x"),
    ("powershell", "Copy-Item README.md ../c.md"),
    ("powershell", "Copy-Item README.md -Dest ../c.md"),
    ("powershell", "Set-Content -Path:../colon.txt -Value x"),
    ("powershell", "Remove-Item README.md,../x.txt"),
    ("powershell", "Expand-Archive a.zip ../out"),
    ("powershell", "Compress-Archive src ../out.zip"),
    ("powershell", "Set-Location ..; New-Item x"),
    ("powershell", "Set-Content Env:\\PERMSEC x"),
    ("powershell", "New-Item -Path HKCU:\\Software\\Permsec"),
]

OPTIONAL_OUTSIDE = [
    ("bash", "curl -o ../page.html https://example.com"),
    ("bash", "curl --output=../page.html https://example.com"),
    ("bash", "wget -O ../page.html https://example.com"),
    ("bash", "wget -P {other} https://example.com"),
    ("bash", "git clone https://example.com/r.git {other}/clone"),
    ("bash", "scp host:/etc/passwd ../passwd"),
    ("powershell", "Invoke-WebRequest https://example.com -OutFile ../page.html"),
]

INSIDE = [
    ("bash", "echo x > notes.txt"),
    ("bash", "echo hello ../world > notes.txt"),
    ("bash", "cd src && touch x.py"),
    ("bash", "cd src; touch x.py"),
    ("bash", "sed -i 's/x/y/' README.md"),
    ("bash", "sed -n '1,5p;/x/d' README.md"),
    ("bash", "awk '$1 > 5 {print $2}' README.md"),
    ("bash", "cargo test > test.log 2>&1"),
    ("bash", "sort -o sorted.txt README.md"),
    ("bash", "env FOO=1 cargo test"),
    ("bash", "RUST_LOG=debug cargo test"),
    ("bash", "git worktree add wt"),
    ("bash", "echo x > \"{ws}/notes.txt\""),
    ("powershell", "Set-Content -Path notes.txt -Value x"),
    ("powershell", "Set-Content -Path {ws}\\notes.txt -Value ../x"),
    ("powershell", "Copy-Item README.md src/c.md"),
]


@pytest.fixture()
def places(tmp_path):
    ws = tmp_path / "ws"
    (ws / "src" / "deep").mkdir(parents=True)
    (ws / "README.md").write_text("read me\n")
    other = tmp_path / "other"
    other.mkdir()
    return str(ws), str(other)


def _describe(places, shell, command, categories):
    ws, other = places
    command = command.replace("{other}", other.replace("\\", "/")).replace("{ws}", ws)
    request = {"shell_cwd": ws, "shell": shell, "tool_call": {
        "kind": "execute", "title": command, "raw_input": {"command": command},
        "_meta": {"mars/tool": {"name": "PowerShell" if shell == "powershell" else "Bash",
                                "shell": shell}}}}
    return describe(request, cwd=ws, workspaces=[ws], categories=categories,
                    protected=[os.path.join(os.path.dirname(ws), "brain")],
                    run_workspace=ws, shell=shell)


@pytest.mark.parametrize("shell,command", OUTSIDE)
def test_a_write_outside_the_workspace_is_outside(places, shell, command):
    op = _describe(places, shell, command, DEFAULT_CATEGORIES)
    assert not op.within, (op.category, op.resources)


@pytest.mark.parametrize("shell,command", OPTIONAL_OUTSIDE)
def test_a_consented_network_command_still_writes_only_inside(places, shell, command):
    op = _describe(places, shell, command, CATEGORIES)
    assert not op.within, (op.category, op.resources)


@pytest.mark.parametrize("shell,command", INSIDE)
def test_a_write_inside_the_workspace_stays_routine(places, shell, command):
    op = _describe(places, shell, command, DEFAULT_CATEGORIES)
    assert op.within, (op.category, op.outside)


def test_an_unquoted_windows_path_in_bash_is_checked_where_bash_writes_it(places):
    """Real Bash writes `C:\\a\\b` as one file in its own directory (Git Bash): read as
    the path its author means, with that directory checked too."""
    ws, other = places
    if os.name != "nt":
        pytest.skip("a drive path is a Windows path")
    inside = _describe(places, "bash", f"echo x > {ws}\\notes.txt", DEFAULT_CATEGORIES)
    assert inside.within, inside.outside
    request = {"shell_cwd": other, "shell": "bash", "tool_call": {
        "kind": "execute", "title": f"echo x > {ws}\\notes.txt",
        "raw_input": {"command": f"echo x > {ws}\\notes.txt"},
        "_meta": {"mars/tool": {"name": "Bash", "shell": "bash"}}}}
    away = describe(request, cwd=other, workspaces=[ws], categories=DEFAULT_CATEGORIES,
                    run_workspace=ws, shell="bash")
    assert not away.within
