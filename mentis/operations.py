"""What an agent's permission request would DO, in words, and whether it is
inside the task it was authorised for (docs/run-consent.md, section 3).

A backend asks permission with a tool call: a kind (`read`, `edit`,
`execute`, ...), a title -- for a shell tool, the command itself -- its raw
input and the paths it names. Mentis used to put that title in front of the
owner as the question. This reads it instead, as ONE OPERATION: what it does
(`category`), what it touches (`resources`), which tool it is for "allow
this tool for this run" (`tool`), and whether it stays inside the task's
boundary (`within`, with `outside` saying why not, in words).

CLASSIFIED OR NOT ROUTINE. A shell command is split into its simple commands
(`;`, `&&`, `||`, `|`, newlines, braces, loop keywords) and every one of them
must be recognised: a known read-only program, a write whose target can be
resolved, a test or build tool, local Git. Anything not recognised --
an unknown program, inline code (`python -c`, `node -e`, `bash -c`),
command substitution, a write to a path held in a variable -- is `other` and
never routine: it is asked, unless the owner allowed that tool for the run.

THIS GRANTS NOTHING. It describes; `mentis.web.permissions` decides, under
the run's grant and the consent the owner gave. A description that is wrong
in the safe direction (asks when it need not) costs a question; this is
written to be wrong only that way.
"""

from __future__ import annotations

import contextvars
import fnmatch
import json
import os
import re
from dataclasses import asdict, dataclass, field

#: Categories routine work is made of, permitted by default under consent.
DEFAULT_CATEGORIES = ("read", "edit", "test", "build", "run", "git")
#: Categories the owner may add; outside the task otherwise.
OPTIONAL_CATEGORIES = ("delete", "git-remote", "network", "install")
CATEGORIES = DEFAULT_CATEGORIES + OPTIONAL_CATEGORIES

#: Inside a workspace, files that become commands or grant permissions are
#: the owner's all the same: Git's hooks and config, agent and editor
#: settings. Writing one would run code, or widen an agent's authority, later.
GUARDED = {".git", ".claude", ".codex", ".gemini", ".kimi", ".agents",
           ".vscode", ".idea", ".mcp.json", ".gitmodules", ".gitattributes",
           ".husky", ".github"}

#: Programs that only read (or only print), whatever their arguments, apart
#: from the exceptions `_simple` checks (sed -i, find -delete, ...).
READERS = {
    "ls", "dir", "cat", "head", "tail", "less", "more", "wc", "grep", "egrep",
    "fgrep", "rg", "ag", "find", "fd", "tree", "stat", "file", "du", "df",
    "sort", "uniq", "cut", "tr", "column", "diff", "cmp", "comm", "jq", "yq",
    "sed", "awk", "basename", "dirname", "realpath", "readlink", "pwd", "echo",
    "printf", "true", "false", "test", "[", "which", "where", "type",
    "command", "date", "env", "printenv", "whoami", "hostname", "uname",
    "sleep", "nl", "od", "hexdump", "xxd", "md5sum", "sha1sum", "sha256sum",
    "cd", "pushd", "popd", "seq", "tac", "rev", "fold", "fmt", "paste",
    "join", "expand", "tee",  # tee: its file arguments are writes (_simple)
    # PowerShell, by its own names and aliases
    "get-content", "gc", "get-childitem", "gci", "get-item", "gi",
    "get-itemproperty", "select-string", "sls", "test-path", "resolve-path",
    "get-location", "gl", "set-location", "sl", "push-location",
    "pop-location", "measure-object", "measure", "select-object", "select",
    "sort-object", "sort", "where-object", "where", "?", "foreach-object",
    "foreach", "%", "format-table", "ft", "format-list", "fl", "out-string",
    "out-null", "write-output", "write", "write-host", "get-date",
    "start-sleep", "get-command", "gcm", "get-filehash", "compare-object",
    "group-object", "convertfrom-json", "convertto-json", "get-process",
    "gps", "get-member", "gm", "get-help", "join-path", "split-path",
    "get-psdrive", "get-variable", "get-acl", "get-itempropertyvalue",
}
#: Programs whose file arguments are written.
WRITERS = {
    "mkdir", "md", "touch", "cp", "copy", "mv", "move", "rm", "del", "erase",
    "rmdir", "rd", "ln", "chmod", "unlink", "truncate", "patch",
    "set-content", "sc", "add-content", "ac", "out-file", "new-item", "ni",
    "remove-item", "ri", "copy-item", "cpi", "move-item", "mi",
    "rename-item", "rni", "clear-content", "clc", "expand-archive",
    "compress-archive",
}
#: Test, lint and type-check tools; run inside the workspace.
TESTERS = {"pytest", "py.test", "tox", "nox", "ruff", "mypy", "pyright",
           "flake8", "pylint", "black", "isort", "vitest", "jest", "mocha",
           "eslint", "prettier", "tsc", "ctest"}
BUILDERS = {"make", "cmake", "ninja", "msbuild", "vite", "esbuild", "webpack",
            "rollup", "gradle", "mvn"}
NETWORK = {"curl", "wget", "invoke-webrequest", "iwr", "invoke-restmethod",
           "irm", "gh", "ssh", "scp", "sftp", "ftp", "telnet", "nc", "ncat",
           "start-bitstransfer", "rsync"}
#: Programs that run whatever they are given: inline code, another shell.
RUNNERS_OF_ANYTHING = {"bash", "sh", "zsh", "pwsh", "powershell",
                       "powershell.exe", "pwsh.exe", "cmd", "cmd.exe", "eval",
                       "exec", "invoke-expression", "iex", "start-process",
                       "saps", "start", "xargs", "sudo", "runas", "nohup",
                       "invoke-command", "icm", "source", "."}
PYTHONS = {"python", "python3", "py", "python.exe", "python3.exe"}
NODES = {"node", "node.exe", "deno", "bun"}
PACKAGERS = {"npm", "npx", "pnpm", "yarn"}

_GIT_READ = {"status", "log", "diff", "show", "rev-parse", "merge-base",
             "ls-files", "ls-tree", "blame", "describe", "shortlog",
             "cat-file", "grep", "reflog", "rev-list", "for-each-ref",
             "name-rev", "whatchanged", "count-objects", "check-ignore",
             "show-ref", "help", "version", "--version"}
_GIT_LOCAL = {"add", "commit", "checkout", "switch", "restore", "merge",
              "rebase", "stash", "cherry-pick", "revert", "mv", "rm", "apply",
              "am", "init", "notes", "bisect", "format-patch", "worktree",
              "branch", "tag", "reset", "clean", "gc", "prune", "maintenance",
              "update-index", "commit-tree", "read-tree", "write-tree",
              "symbolic-ref", "update-ref", "mergetool", "range-diff"}
_GIT_REMOTE = {"fetch", "pull", "push", "clone", "ls-remote", "submodule",
               "remote", "lfs", "archive", "send-email", "request-pull"}

_NEUTRAL_REDIRECT = {"/dev/null", "nul", "$null", "&1", "&2"}
_SEPARATORS = {";", "&&", "||", "|", "&", "\n", "{", "}", "(", ")"}
_KEYWORDS = {"for", "in", "do", "done", "if", "then", "else", "elif", "fi",
             "while", "until", "case", "esac", "function", "foreach",
             "try", "catch", "finally", "!", "time"}


@dataclass
class Operation:
    summary: str
    action: str
    category: str
    kind: str | None = None
    resources: list[str] = field(default_factory=list)
    workspace: str | None = None
    tool: str = ""
    tool_label: str = ""
    within: bool = False
    outside: list[str] = field(default_factory=list)
    command: str | None = None
    cwd: str | None = None
    agent_says: str | None = None
    why: str | None = None
    #: every simple command's own category, for the log and the tests
    parts: list[str] = field(default_factory=list)
    #: True when every path it writes or runs in was resolved and is inside
    #: the workspaces; computed against `workspaces` given to `describe`
    in_workspaces: bool = False
    #: the directory to offer adding to the task's workspaces, when the
    #: operation is outside only because of where it works
    offer_workspace: str | None = None
    #: tools (programs) it uses, for "allow this tool for this run"
    tools: list[str] = field(default_factory=list)

    def to_json(self) -> dict:
        d = asdict(self)
        d.pop("parts", None)
        if d.get("command") and len(d["command"]) > 4000:
            d["command"] = d["command"][:4000] + " …"
        return d


# ---------------------------------------------------------------------------
# paths


def protected_roots() -> list[str]:
    """Locations no consent reaches, read or write: Brains, MARS's data and
    credential stores. Anything under one is outside every task."""
    home = os.path.expanduser("~")
    local = os.environ.get("LOCALAPPDATA") or os.path.join(home, "AppData", "Local")
    roots = [os.path.join(local, "Mentis"), os.path.join(local, "mars"),
             os.environ.get("MARS_DATA_DIR") or "",
             *(os.path.join(home, d) for d in (
                 ".ssh", ".codex", ".claude", ".gemini", ".kimi", ".aws",
                 ".azure", ".gnupg", ".docker", ".kube", ".config\\gh",
                 ".config/gh", ".git-credentials", ".npmrc", ".pypirc",
                 ".netrc", "_netrc", ".mentis-ambient-backup"))]
    extra = os.environ.get("MENTIS_PROTECTED_PATHS") or ""
    roots += [p for p in extra.split(os.pathsep) if p]
    return [norm(r) for r in roots if r]


_SECRET_NAMES = re.compile(
    r"(^|[\\/])(\.env(\.[^\\/]*)?|auth\.json|credentials(\.[^\\/]*)?|"
    r"id_(rsa|ed25519|ecdsa|dsa)(\.pub)?|[^\\/]*\.pem|[^\\/]*\.pfx|"
    r"[^\\/]*\.key)$", re.I)


def norm(path: str) -> str:
    try:
        return os.path.normcase(os.path.realpath(path))
    except (OSError, ValueError):
        return os.path.normcase(os.path.abspath(path))


def inside(path: str, root: str) -> bool:
    try:
        p, r = norm(path), norm(root)
        return os.path.commonpath([p, r]) == r
    except (ValueError, OSError):
        return False


def is_protected(path: str, roots: list[str] | None = None) -> bool:
    if _SECRET_NAMES.search(path.replace("/", os.sep)):
        return True
    return any(inside(path, r) for r in (roots if roots is not None
                                         else protected_roots()))


#: Names that make a location protected wherever they are (the native reader's
#: `protected_spelling` components): no run's own directory is one, or holds one.
PROTECTED_NAMES = {".ssh", ".codex", ".claude", ".gemini", ".kimi", ".aws", ".azure",
                   ".gnupg", ".docker", ".kube", ".mentis-ambient-backup",
                   ".git-credentials", ".npmrc", ".pypirc", ".netrc", "_netrc"}

#: THE RUN'S OWN FILES (accept6 D2): the directories its runtime saves this session's
#: own oversize tool results in, as MARS declared them (`own_files`, `describe` sets it
#: from the request). A READ strictly inside one is the run reading back what it was
#: handed, not a protected location; anything else there is as before.
_OWN_FILES: contextvars.ContextVar[tuple[str, ...]] = contextvars.ContextVar(
    "_OWN_FILES", default=())


def own_file_dirs(declared, roots: list[str]) -> tuple[str, ...]:
    """The declared own-file directories this reader accepts: absolute, spelt without
    `.`/`..`, not protected-named themselves, and holding neither the home directory nor
    any protected root (a Brain, MARS's data, a credential store). Anything else is
    ignored: then its files are read as before (fail closed)."""
    if not isinstance(declared, (list, tuple)):
        return ()
    home = os.path.expanduser("~")
    out: list[str] = []
    for d in declared[:16]:
        if not isinstance(d, str) or not d or "\0" in d or not os.path.isabs(d):
            continue
        parts = [x for x in re.split(r"[\\/]+", d) if x]
        if not parts or any(x in (".", "..") for x in parts) \
                or parts[-1].casefold() in PROTECTED_NAMES:
            continue
        if any(inside(r, d) for r in [home, *roots] if r):
            continue
        # not inside a Brain or other data root (a credential store, protected by its
        # name, may hold it: `~/.claude/projects/...`)
        if any(inside(d, r) for r in roots
               if r and os.path.basename(r.rstrip("\\/")).casefold() not in PROTECTED_NAMES):
            continue
        out.append(d)
    return tuple(out)


def _within_spelt(path: str, root: str) -> bool:
    """`path` inside `root` as written (`..` resolved, links not followed)."""
    try:
        p = os.path.normcase(os.path.abspath(path))
        r = os.path.normcase(os.path.abspath(root))
        return os.path.commonpath([p, r]) == r
    except (ValueError, OSError):
        return False


def own_file(path: str, dirs: tuple[str, ...] | None = None) -> bool:
    """Whether reading `path` reads the run's own saved files: inside a declared
    directory both as written and as it really is (`inside` follows links), with no
    protected name below it and no secret name."""
    dirs = _OWN_FILES.get() if dirs is None else dirs
    if not dirs or not isinstance(path, str) or _SECRET_NAMES.search(path.replace("/", os.sep)):
        return False
    for d in dirs:
        if not (_within_spelt(path, d) and inside(path, d)):
            continue
        below = [os.path.relpath(os.path.abspath(path), os.path.abspath(d)),
                 os.path.relpath(norm(path), norm(d))]
        if any(x.casefold() in PROTECTED_NAMES or x == ".."
               for rel in below for x in re.split(r"[\\/]+", rel)):
            continue
        return True
    return False


def is_guarded(path: str, root: str) -> bool:
    try:
        rel = os.path.relpath(norm(path), norm(root))
    except ValueError:
        return False
    parts = [x.casefold() for x in rel.replace("\\", "/").split("/")]
    return any(p in {g.casefold() for g in GUARDED} for p in parts)


def _msys(path: str) -> str:
    """`/c/Work/x` (Git Bash) as `C:\\Work\\x`; others unchanged."""
    m = re.match(r"^/([a-zA-Z])(/.*)?$", path)
    if m and os.name == "nt":
        return f"{m.group(1).upper()}:{(m.group(2) or '/').replace('/', os.sep)}"
    return path


#: Whether the command being read is read as PowerShell (`_describe_command_as` sets it):
#: how a path word is unquoted and unescaped.
_READING_POWERSHELL: contextvars.ContextVar[bool] = contextvars.ContextVar(
    "_READING_POWERSHELL", default=False)
#: The directories a Bash reading resolved an unquoted Windows path in (`resolve`): real
#: Bash writes such a path as one file in its own directory, so that directory is checked.
_BASH_WINDOWS_PLACES: contextvars.ContextVar[list | None] = contextvars.ContextVar(
    "_BASH_WINDOWS_PLACES", default=None)
#: THE RECURSIVE SEARCHES a statement runs (`_describe_command_as` sets it while it reads a
#: statement where it means to run): every program read, at any depth of carrying (`env`,
#: `command`, `time`, `uv run`, `$x = ...`), is checked by `secret_search` (permsec follow-up).
_SECRET_SEARCHES: contextvars.ContextVar[list | None] = contextvars.ContextVar(
    "_SECRET_SEARCHES", default=None)
#: WHY THE STATEMENT BEING READ IS RESERVED to the owner (`_reserved`), found where its
#: program and words are known (`_simple_unredirected`) and kept on its part (`_simple`).
_RESERVED: contextvars.ContextVar[list | None] = contextvars.ContextVar(
    "_RESERVED", default=None)
_WINDOWS_WORD = re.compile(r"^[A-Za-z]:\\[^/'\"$\s]*$")


def shell_word(token: str, powershell: bool = False) -> str | None:
    r"""A WORD AS ITS SHELL PASSES IT: quotes removed; in Bash a backslash outside quotes
    escapes the next character (`.\./x` is `../x`) and inside double quotes only before `$`,
    a backtick, `"` and `\`; in PowerShell a backslash is a plain character and a doubled
    quote is one quote. None for an unbalanced quote."""
    out, i, n = [], 0, len(token)
    while i < n:
        c = token[i]
        if c in "'\"":
            j, buf = i + 1, []
            while True:
                if j >= n:
                    return None
                d = token[j]
                if d == c:
                    if powershell and token.startswith(c, j + 1):
                        buf.append(c)
                        j += 2
                        continue
                    break
                if c == '"' and d == "\\" and not powershell and j + 1 < n:
                    if token[j + 1] in '$`"\\':
                        buf.append(token[j + 1])
                        j += 2
                        continue
                    if token[j + 1] == "\n":
                        j += 2
                        continue
                buf.append(d)
                j += 1
            out.append("".join(buf))
            i = j + 1
            continue
        if c == "\\" and not powershell and i + 1 < n:
            if token[i + 1] != "\n":
                out.append(token[i + 1])
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


#: What a word may hold to be read unquoted with the same meaning: no quote, escape, variable,
#: glob, brace, home or (PowerShell) array or splat character.
_PLAIN_WORD = re.compile(r"^[A-Za-z0-9_+=.:/^-]+$")
_PLAIN_WORD_BASH = re.compile(r"^[A-Za-z0-9_+=.:/^,@%-]+$")


def as_passed(word: str, powershell: bool = False) -> str:
    """A COMMAND WORD AS THE PROGRAM RECEIVES IT, for reading options, subcommands and the
    program's name (rev2 run 21, M1): `"-e"`, `\\-e`, `-''e` are all `-e`. Quotes and Bash
    escapes are removed where the result means the same unquoted; an option whose value holds
    such characters keeps its name bare and its value quoted (`"--eval=a b"` is
    `--eval='a b'`). Any other word -- a quoted glob, brace, `~`, variable, a Windows path
    read in Bash, an unbalanced quote -- is left as written: the readers that resolve it
    unquote it themselves, and fail closed where they cannot."""
    if not any(c in word for c in "'\"\\"):
        return word
    if not powershell and _WINDOWS_WORD.match(word):
        return word
    text = shell_word(word, powershell)
    if text is None or text == word or not text:
        return word
    if (_PLAIN_WORD_BASH if not powershell else _PLAIN_WORD).match(text):
        return text
    m = re.match(r"^-+[A-Za-z0-9_-]*=?", text)
    if not m or m.end() == len(text):
        return word
    value = text[m.end():]
    if powershell:
        return m.group(0) + "'" + value.replace("'", "''") + "'"
    return m.group(0) + "'" + value.replace("'", "'\\''") + "'"


def resolve(token: str, cwd: str | None) -> str | None:
    """A path token as an absolute path, or None when it cannot be known
    (a variable, a glob root that is not a directory, no cwd, `~user`, a
    drive-relative `C:x`, a PowerShell provider such as `Env:` or `HKCU:`, a
    splat or an array). The word is read as the shell being read reads it
    (`_READING_POWERSHELL`): quotes and Bash's escapes are applied first."""
    powershell = _READING_POWERSHELL.get()
    raw = token.strip()
    if not raw or "$" in raw or "`" in raw or "%" in raw and re.search(r"%\w+%", raw):
        return None
    if not powershell and _WINDOWS_WORD.match(raw):
        # AN UNQUOTED WINDOWS PATH is read in Bash too as the path its author means. Real
        # Bash drops the backslashes and writes one file of the joined name in its own
        # directory (Git Bash, verified 12-03): that directory is checked as well.
        t = raw
        places = _BASH_WINDOWS_PLACES.get()
        if places is not None:
            places.append(cwd)
    else:
        t = shell_word(raw, powershell)
    if not t or t.lower() in _NEUTRAL_REDIRECT:
        return None
    if powershell and (t.startswith("@") or "," in t):
        return None
    if ":" in t:
        head = t.split(":", 1)[0]
        if len(head) >= 2 and not re.search(r"[\\/]", head):
            return None
    if powershell and os.name != "nt":
        t = t.replace("\\", "/")       # PowerShell's separator on every system
    if t.startswith("~"):
        if not (t == "~" or t[1] in "/\\"):
            return None
        t = os.path.expanduser(t)
    t = _msys(t)
    if re.match(r"^[a-zA-Z]:(?![\\/])", t):
        return None
    # A glob names files under its fixed part; that part is what is touched --
    # unless the pattern climbs out again (`a*/../../x`), or A COMPONENT CAN MATCH `..`
    # (`.?`, `.*`, `[.][.]`: a leading dot matched explicitly, which every shell expands
    # to the parent in some version). `*` and `?` never match a leading dot.
    if any(c in t for c in "*?["):
        if any(any(c in comp for c in "*?[") and comp[:1] not in ("*", "?")
               and fnmatch.fnmatchcase("..", comp) for comp in re.split(r"[\\/]", t)):
            return None
        fixed = re.split(r"[*?\[]", t, 1)[0]
        if ".." in re.split(r"[\\/]", t[len(fixed):]):
            return None
        t = fixed or "."
    if not os.path.isabs(t):
        if not cwd:
            return None
        t = os.path.join(cwd, t)
    normal = os.path.normpath(t)
    # `link/..` is the link target's parent, as the kernel reads it, not the link's directory
    if os.name != "nt" and ".." in re.split(r"[\\/]", t):
        real = os.path.realpath(t)
        if real != os.path.realpath(normal):
            return real
    return normal


def _looks_like_path(token: str) -> bool:
    t = token.strip("'\"")
    if not t or t.startswith("-") and not t.startswith("-/"):
        return False
    if re.match(r"^[a-z][a-z0-9+.-]*://", t, re.I):
        return False
    return ("/" in t or "\\" in t or t.startswith(".") or t.startswith("~")
            or bool(re.match(r"^[a-zA-Z]:", t)))


def repository_root(path: str) -> str | None:
    """The Git work tree holding `path`, or its directory: what to offer
    adding to a task's workspaces."""
    p = path if os.path.isdir(path) else os.path.dirname(path)
    cur = p
    for _ in range(40):
        if os.path.exists(os.path.join(cur, ".git")):
            return os.path.normpath(cur)
        up = os.path.dirname(cur)
        if up == cur:
            break
        cur = up
    return os.path.normpath(p) if p and os.path.isdir(p) else None


# ---------------------------------------------------------------------------
# shell


def tokens(command: str, powershell: bool = False) -> list[str] | None:
    """Words and operators, quotes kept on words. None for what cannot be
    read safely: command substitution, process substitution, a here-doc.
    In PowerShell a backtick escapes the next character; in Bash it is
    command substitution."""
    out, i, n = [], 0, len(command)
    word = ""

    def push():
        nonlocal word
        if word:
            out.append(word)
            word = ""

    while i < n:
        c = command[i]
        if powershell and c == "@" and i + 1 < n and command[i + 1] in "'\"":
            # A POWERSHELL HERE-STRING `@'...'@` / `@"..."@` holds its quotes literally to a
            # closing `'@` at a line start: not modelled, not read (rev2 run 32 F6).
            return None
        if not powershell and command.startswith("$'", i):
            # BASH ANSI-C QUOTING `$'...'`: a backslash escapes inside it, `\'` too, so its
            # quotes pair differently (`echo $'a\' #'; rm ../v` removes): not modelled, not
            # read (rev2 run 32 F5).
            return None
        if c in "'\"":
            j = i + 1
            while j < n and command[j] != c:
                # a backslash escapes inside double quotes in Bash only: in PowerShell `"x\"`
                # ends there (permsec follow-up 3), and a backtick escapes there instead
                # (`` "a`" #" ; Remove-Item ..\v `` removes: permsec F5 round)
                if c == '"' and j + 1 < n and (
                        command[j] == "`" if powershell else command[j] == "\\"):
                    j += 1
                j += 1
            if j >= n:
                return None                       # unbalanced quote
            inner = command[i + 1:j]
            if c == '"' and ("$(" in inner or "`" in inner and not powershell):
                return None
            word += command[i:j + 1]
            i = j + 1
            continue
        if command.startswith("$(", i):
            return None
        if powershell and command.startswith("${", i):
            # A POWERSHELL BRACED VARIABLE is one word, `#` and all (`${a#b}`; rev2 run 29 F4).
            # One holding an escape, or left open, is not read.
            j = command.find("}", i + 2)
            if j < 0 or "`" in command[i + 2:j]:
                return None
            word += command[i:j + 1]
            i = j + 1
            continue
        if not powershell and command.startswith("${", i):
            # A PARAMETER EXPANSION is one piece of its word, `#` and all (`${#x}` is a
            # length, not a comment that hides the rest: rev2 G1). One holding a command, or
            # left open, is not read.
            j = command.find("}", i + 2)
            if j < 0 or any(s in command[i + 2:j] for s in ("$", "`", "{", "'", '"', "\\")):
                return None
            word += command[i:j + 1]
            i = j + 1
            continue
        if c == "`":
            if not powershell:
                return None
            word += command[i:i + 2]
            i += 2
            continue
        if command.startswith("<(", i) or command.startswith(">(", i) \
                or command.startswith("<<", i):
            return None
        if c == "\\" and not powershell and command.startswith("\n", i + 1):
            # BASH JOINS A BACKSLASH-NEWLINE before it splits words: the word goes on, and a `#`
            # after it is in the word, not a comment (`echo x\<LF>#y ; rm ../v` removes; rev2
            # run 29 F4). Before CR-LF Git Bash joins and Linux bash does not: not read.
            i += 2
            continue
        if c == "\\" and not powershell and command.startswith("\r\n", i + 1):
            return None
        if c == "\\" and not powershell and i + 1 < n:
            word += command[i:i + 2]           # `\(` is a word, not a group
            i += 2
            continue
        if c in " \t\r":
            push()
            i += 1
            continue
        if powershell and (c == "#" or command.startswith("<#", i)) and (
                word or i > 0 and command[i - 1] not in " \t\r\n;|&(){},"):
            # IN POWERSHELL `#` AND `<#` OPEN A COMMENT ONLY WHERE A TOKEN STARTS. Inside one it
            # depends on the parser's mode (`echo a<#b`, `echo a#b` are words; `echo "a"#b`,
            # `$x = 1#b` comments), and straight after an escape it is a word (`` a` #b ``): not
            # read (rev2 run 29 F4).
            return None
        if powershell and command.startswith("<#", i):
            # A POWERSHELL BLOCK COMMENT runs to `#>`, across lines; what follows it is read
            # (`<# x #> Set-Content ../x y` sets content). One left open is not read.
            j = command.find("#>", i + 2)
            if j < 0:
                return None
            push()
            i = j + 2
            continue
        if c == "#" and not word and (powershell or i == 0 or command[i - 1] in " \t\r\n;|&()<>"):
            # A COMMENT runs to the end of the line. In Bash only a word that starts with `#`
            # begins one: `{#x}`, `a}#b` are words (`{` and `}` are separators here only).
            j = command.find("\n", i)
            i = n if j < 0 else j
            continue
        if not powershell and command.startswith("&>", i):
            # BASH'S `&>` / `&>>` (ADJACENT) redirect both outputs: the redirect itself, no
            # background job. `cmd & > f` (apart) is a background job and then a redirect
            # (rev2 run 61, F1); PowerShell has no `&>`.
            push()
            appends = command.startswith("&>>", i)
            out.append(">>" if appends else ">")
            i += 3 if appends else 2
            continue
        two = command[i:i + 2]
        if two in ("&&", "||", "2>", ">>"):
            if two == "2>":
                push()
                j = i + 2
                if command.startswith("&1", j):
                    out.append("2>&1")
                    i = j + 2
                    continue
                if command.startswith(">", j):
                    # `2>>` APPENDS the stream to a file: the word after it is written, not
                    # a file named `>` (rev2 H1)
                    out.append(">>")
                    i = j + 1
                    continue
                out.append("2>")
                i = j
                continue
            push()
            out.append(two)
            i += 2
            continue
        if c in ";|&\n{}()<>":
            push()
            out.append(c)
            i += 1
            continue
        word += c
        i += 1
    push()
    return out


def _keyword(word: str) -> bool:
    """A word a statement starts with that is the shell's, not a program: `time` only in Bash
    (rev2 run 23, N2): in PowerShell `time "rm" "..\\victim"` RUNS a program named `time`."""
    low = word.lower()
    return low in _KEYWORDS and not (low == "time" and _READING_POWERSHELL.get())


def statements(toks: list[str]) -> list[list[str]]:
    """The simple commands in a token list, with redirections kept on the
    command they belong to and loop keywords stripped."""
    out, cur = [], []
    for t in toks:
        if t in _SEPARATORS:
            if cur:
                out.append(cur)
            cur = []
            continue
        if not cur and _keyword(t):
            continue
        cur.append(t)
    if cur:
        out.append(cur)
    # `for x in a b c` leaves `x in a b c`; `in` lists are values, not commands
    cleaned = []
    for s in out:
        if len(s) >= 2 and s[1] == "in" and re.match(r"^\$?\w+$", s[0]):
            continue
        cleaned.append(s)
    return cleaned


def _unwrap(raw) -> str | None:
    """The command a request runs, as one string: Codex sends argv. A shell
    wrapper inside it is read by `wrapped_command`; this only joins."""
    if isinstance(raw, str):
        return raw
    if isinstance(raw, (list, tuple)) and raw and all(isinstance(x, str) for x in raw):
        return " ".join(_quote(x) for x in raw)
    return None


def _quote(x: str) -> str:
    return x if re.match(r"^[\w@%+=:,./\\-]+$", x) else '"' + x.replace('"', '\\"') + '"'


# ---------------------------------------------------------------------------
# a shell around the command


#: THE SHELLS A RUNTIME WRAPS A COMMAND IN, by program name, and the shell the
#: wrapped script is read in. Codex shows a request to leave its sandbox as
#: `"C:\\...\\powershell.exe" -Command '<script>'` (round 2 E; the strings in
#: tests/test_shell_wrappers.py are the ones it sent).
_WRAPPER_SHELLS = {"powershell": "powershell", "pwsh": "powershell",
                   "bash": "bash", "sh": "bash", "cmd": "cmd"}
#: Options that change nothing about what the script does, before the one that
#: names it. Anything else (`-EncodedCommand`, `-File`, `-ExecutionPolicy`,
#: `/s`, `--rcfile`, a script's own arguments) is not read.
_WRAPPER_QUIET = {"powershell": {"-noprofile", "-nop", "-nologo", "-noninteractive", "-noni"},
                  "bash": {"-l", "--login", "--noprofile", "--norc"},
                  "cmd": {"/d"}}
_WRAPPER_SCRIPT = {"powershell": {"-command", "-c"}, "bash": {"-c", "-lc"}, "cmd": {"/c"}}
#: Windows PowerShell's own folder, which `_the_system_program` (System32's own
#: files only) does not cover.
_SYSTEM_ROOT = os.environ.get("SystemRoot", r"C:\Windows")
_WINDOWS_POWERSHELL = tuple(
    os.path.join(_SYSTEM_ROOT, d, "WindowsPowerShell", "v1.0", "powershell.exe")
    .replace("\\", "/").lower() for d in ("System32", "SysWOW64"))


class _Unreadable:
    """A shell wrapper Mentis recognised and could not read with confidence."""


UNREADABLE_WRAPPER = _Unreadable()


def _wrapper_shell(program: str) -> str | None:
    """The shell a wrapper program is, or None. A bare name, or the system's own
    program by its absolute path (`C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\
    powershell.exe`, `C:\\Program Files\\Git\\bin\\bash.exe`); not a copy anywhere
    else, which runs whatever it holds."""
    name = os.path.basename(program.replace("\\", "/")).lower()
    if name.endswith(".exe"):
        name = name[:-4]
    shell = _WRAPPER_SHELLS.get(name)
    if shell is None:
        return None
    norm = re.sub(r"/+", "/", program.replace("\\", "/")).lower()
    if "/" in norm and not (_the_system_program(norm) or norm in _WINDOWS_POWERSHELL):
        return None
    return shell


def _wrapped(argv: list[str]):
    """What a wrapper argv runs: (script, shell), None when argv is not a shell
    wrapper, or UNREADABLE_WRAPPER when it is one Mentis cannot read: an option it
    does not know, no script, or anything after the script."""
    shell = _wrapper_shell(argv[0]) if argv else None
    if shell is None:
        return None
    quiet, script = _WRAPPER_QUIET[shell], _WRAPPER_SCRIPT[shell]
    i = 1
    while i < len(argv) and argv[i].lower() in quiet:
        i += 1
    if i >= len(argv) or argv[i].lower() not in script or len(argv) < i + 2:
        return UNREADABLE_WRAPPER
    rest = argv[i + 1:]
    if len(rest) > 1:
        # cmd runs the rest of its line; plain words only, joined as they were
        if shell != "cmd" or any(re.search(r"[\s\"']", w) or not w for w in rest):
            return UNREADABLE_WRAPPER
        rest = [" ".join(rest)]
    inner = rest[0]
    if not inner.strip() or (shell == "powershell" and inner.strip() == "-"):
        return UNREADABLE_WRAPPER
    if shell == "cmd":
        # CMD IS NEVER READ. It looks for a bare program in the current directory
        # (`git.bat`, `git.cmd`) before PATH, so `cmd /c git status` runs whatever
        # the session wrote into its workspace under that name -- something neither
        # Bash nor PowerShell does, so no reading of the line says what it runs.
        return UNREADABLE_WRAPPER
    return inner, shell


#: An unquoted word of a wrapper's command line: a program, an option, a path.
_PLAIN_WORD = re.compile(r"[A-Za-z0-9_+=:,./-]")


def _unquoted(word: str, posix: bool) -> str | None:
    """One word of a wrapper's own command line, its quotes removed, as Bash
    (`posix`) or PowerShell would read it; None for anything that is not plain
    literal text in that shell (a variable, an escape outside quotes, a glob)."""
    out, i, n = [], 0, len(word)
    while i < n:
        c = word[i]
        if c == "'":
            j = word.index("'", i + 1)
            if not posix and word.startswith("'", j + 1):
                return None                      # PowerShell's '' escape
            out.append(word[i + 1:j])
            i = j + 1
            continue
        if c == '"':
            j, k = i + 1, i + 1
            while word[k] != '"':
                # a backslash escapes in Bash only (permsec follow-up 3)
                k += 2 if word[k] == "\\" and posix else 1
            j = k
            body = word[i + 1:j]
            if "$" in body or "`" in body:
                return None
            if posix:
                body = re.sub(r'\\([\\"$`\n])', r"\1", body)
            elif '\\"' in body:
                return None                      # PowerShell does not escape with \
            out.append(body)
            i = j + 1
            continue
        if c == "\\" and not posix:
            out.append(c)
            i += 1
            continue
        if not _PLAIN_WORD.match(c):
            return None
        out.append(c)
        i += 1
    return "".join(out)


def _outer_argv(command: str, posix: bool) -> list[str] | None:
    """A command line as the words it passes, when it is one simple command of
    plain words in that shell; None otherwise."""
    toks = tokens(command, powershell=not posix)
    if not toks:
        return None
    argv = []
    for t in toks:
        if t in _SEPARATORS or t in (">", ">>", "2>", "2>&1", "<"):
            return None
        w = _unquoted(t, posix)
        if w is None:
            return None
        argv.append(w)
    return argv


def wrapped_command(command, shell: str | None = None):
    """THE COMMAND A SHELL WRAPPER RUNS, read conservatively.

    `command` is an argv list or one command line; `shell` is the shell that
    line is read in, when known. Returns (script, shell of the script -- None
    when it must read the same in Bash and PowerShell), None when it is not a
    shell wrapper, or UNREADABLE_WRAPPER when it is one that cannot be read with
    confidence. A command line whose shell is not known must give the same
    words read as Bash and as PowerShell (Codex quotes its argv the POSIX way,
    and nothing says so)."""
    if isinstance(command, (list, tuple)):
        if not command or not all(isinstance(x, str) for x in command):
            return None
        return _wrapped(list(command))
    if not isinstance(command, str):
        return None
    readings = []
    for posix in ((True, False) if shell is None else (shell.lower() != "powershell",)):
        argv = _outer_argv(command, posix)
        readings.append(argv)
    first = next((a for a in readings if a), None)
    looks = first is not None and _wrapper_shell(first[0]) is not None
    if not looks:
        # NOT A WRAPPER by any reading -- or one this cannot even split into words
        toks = (tokens(command.strip(), powershell=(shell or "").lower() == "powershell")
                or command.split())
        head = toks[0].strip("'\"") if toks else ""
        if head and _wrapper_shell(head) is not None and len(toks) > 1 \
                and toks[1].strip("'\"").lower() in set().union(*_WRAPPER_SCRIPT.values(),
                                                                *_WRAPPER_QUIET.values()):
            return UNREADABLE_WRAPPER
        return None
    if any(a is None for a in readings):
        return UNREADABLE_WRAPPER
    results = [_wrapped(a) for a in readings]
    if any(r is UNREADABLE_WRAPPER or r is None for r in results):
        return UNREADABLE_WRAPPER
    progs = {re.sub(r"[\\/]+", "/", a[0]).lower() for a in readings}
    if len(progs) != 1 or len({r for r in results}) != 1:
        return UNREADABLE_WRAPPER
    return results[0]


@dataclass
class _Part:
    category: str
    program: str
    writes: list[str] = field(default_factory=list)      # resolved
    unknown_writes: int = 0                               # unresolvable targets
    reads: list[str] = field(default_factory=list)       # resolved
    runs_in: str | None = None                           # cwd it runs code in
    why: str | None = None                               # why `other`
    #: it reads where the shell is, and where that is is not reported
    reads_unplaced: bool = False
    #: where else it may run, when it may run in more than one directory
    more_runs_in: list = field(default_factory=list)
    #: THE CODE IT RUNS, resolved (a script, a preloaded module, test files): each must be
    #: inside a workspace, as where it runs must (rev2 L2)
    code: list = field(default_factory=list)
    #: WHAT NO TASK'S CONSENT COVERS (`_reserved`; demoE E-17, E-13, E-18): why the owner
    #: decides this statement each time, whatever categories the task was given
    reserved: str | None = None


def _test_location(args: list[str], cwd: str | None) -> str | None:
    """Where a test command runs. An explicit absolute test target is enough
    when no shell cwd was reported; option parsing remains deliberately
    conservative."""
    if cwd:
        return cwd
    targets = [a for a in args if not a.startswith("-")]
    resolved = [resolve(a, None) for a in targets]
    return resolved[0] if resolved and all(resolved) else None


#: What a PowerShell expression may be made of to read and nothing else
#: (`_simple_unredirected`): a variable with index and property access, a
#: number, a quoted string, a comparison or join operator, a comma.
_PS_PURE_METHODS = ("ToString", "Trim", "TrimStart", "TrimEnd", "ToLower", "ToUpper",
                    "GetType", "Length", "Count")
_PS_ACCESS = (r"(?:\[[^\]()]*\]|\.[A-Za-z_]\w*(?:\(\))?)")
#: A variable's name, with a scope or `env:`. Not a drive (`$C:file`) and not
#: a braced path (`${C:\x}`): those READ A FILE, wherever it is.
_PS_NAME = r"(?:(?:global|script|local|private|env|using):)?[A-Za-z_]\w*(?![\w:])"
_PS_VAR = r"\$(?:" + _PS_NAME + r"|[?^$]|\{" + _PS_NAME + r"\})" + _PS_ACCESS + r"*"
#: A double-quoted string may name variables (`"== $r"`, `"${env:X}"`): they
#: are only substituted. A subexpression `$(...)` runs a command and is not.
_PS_DQUOTED = (r"\"(?:[^\"`$]|`.|\$(?:" + _PS_NAME + r"|[?^$]|\{" + _PS_NAME + r"\})"
               r"|\$(?![({\w?^$:]))*\"")
_PS_VALUE = re.compile(
    r"^(?:" + _PS_VAR + r"|-[a-z]+|\d+(?:\.\d+)?|'[^']*'|" + _PS_DQUOTED + r"|,)+,?$",
    re.IGNORECASE)

#: PowerShell cmdlets that only read this machine, beyond `READERS`, by name:
#: a verb says too little (`Get-History`, `Get-AzKeyVaultSecret`).
PS_READERS = {
    "get-ciminstance", "gcim", "get-wmiobject", "gwmi", "get-service", "gsv",
    "get-nettcpconnection", "get-netudpendpoint", "get-netipaddress", "get-netadapter",
    "get-host", "get-culture", "get-uiculture", "get-uptime", "get-computerinfo",
    "get-timezone", "get-module", "get-alias", "gal", "get-psprovider",
    "get-executionpolicy", "get-hotfix", "get-volume", "get-disk", "get-random",
    "get-unique", "get-verb", "format-wide", "fw", "format-custom", "fc",
    "convertto-csv", "convertfrom-csv", "convertto-html", "convertto-xml",
    "convertfrom-stringdata",
}
#: Parameters that make a cmdlet act on another machine, as someone else, or
#: online. PowerShell takes any unambiguous prefix (`-Co`, `-Cred`).
_PS_REMOTE_PARAMS = ("-computername", "-cimsession", "-session", "-pssession",
                     "-credential", "-online", "-connectionuri", "-uri")


#: Cmdlets on which those parameters do nothing remote (the file system and
#: the pipeline): there `-s` is `-Recurse`'s neighbour, not `-Session`.
_PS_LOCAL_ONLY = {"get-childitem", "gci", "ls", "dir", "get-content", "gc", "cat", "type",
                  "get-item", "gi", "get-itemproperty", "get-itempropertyvalue",
                  "select-string", "sls", "select-object", "select", "sort-object", "sort",
                  "measure-object", "measure", "where-object", "?", "format-table", "ft",
                  "format-list", "fl", "out-string", "test-path", "resolve-path"}


def _ps_cmdlet(name: str) -> bool:
    """A PowerShell cmdlet or its alias, not a coreutils program run from it
    (`wc -c`, `head -c`)."""
    return "-" in name or name in PS_READERS or name in ("gps", "gsv", "gcim", "gwmi", "gal")


#: NATIVE PROGRAMS a PowerShell statement passes its words to as plain strings, so a quoted
#: `"-e"` reaches them as `-e` (rev2 run 22, N1). A positive list: never a cmdlet, an alias
#: (`sc`, `ac`, `cp`, `sort`, `curl`, `tee`, `where`) or a function (`mkdir`), which bind a
#: quoted word as an ARGUMENT; a name not listed here is not taken for a native program.
_PS_NATIVE_PROGRAMS = frozenset({
    "git", "node", "nodejs", "npm", "npx", "pnpm", "pnpx", "yarn", "bun", "bunx", "deno",
    "tsc", "tsx", "ts-node", "jest", "vitest", "eslint", "prettier",
    "python", "python3", "py", "pythonw", "pip", "pip3", "uv", "uvx", "pipx", "poetry",
    "pytest", "ruff", "black", "mypy",
    "cargo", "rustc", "rustup", "go", "dotnet", "java", "javac", "mvn", "gradle", "make", "cmake",
    "wsl", "bash", "sh", "zsh", "pwsh", "powershell", "cmd",
    "robocopy", "xcopy", "findstr", "icacls", "attrib", "takeown", "certutil", "bitsadmin",
    "tar", "zip", "unzip", "7z", "gh", "ssh", "scp", "sftp", "rsync", "docker", "kubectl",
    "tree", "yq", "jq", "sed", "awk", "gawk", "grep", "egrep", "head", "tail", "wc", "find",
    "touch", "ln", "chmod", "truncate", "patch", "uniq", "xxd",
    # CARRIERS read as the program they run (rev2 run 23, N2): `env "rm" "..\victim"` passes
    # `rm` as plain text, so their words are unquoted and the carried program is read
    "env", "command", "time",
})


def _ps_native(raw: str) -> bool:
    """A PowerShell program word naming a native program: `node`, `git.exe`,
    `C:\\Program Files\\nodejs\\node.exe` (rev2 run 22, N1)."""
    word = raw.strip("'\"")
    name = os.path.basename(word.replace("\\", "/")).lower()
    if name.endswith((".exe", ".com")):
        return True
    return not re.search(r"[\\/]", word) and name in _PS_NATIVE_PROGRAMS


def _ps_quoted_parameter(words: list[str]) -> bool:
    """A QUOTED WORD SHAPED LIKE A PARAMETER given to anything but a native program (rev2 run
    22, N1): PowerShell binds `"-Path:README.md"`, `'-Path'` and `-"Path:x"` given to a cmdlet,
    an alias (`sc`, `ac`, `ri`), a function, a script or an unknown name as a positional
    ARGUMENT, which the readers here would take for the parameter or misplace (a piped
    receiver's path). Such a statement is not read: it asks. (A quoted value of a plain
    parameter, `-Path:"a b"`, is not one.)"""
    if words and words[0] == "&":
        words = words[1:]
    if not words or _ps_native(words[0].lstrip("&")):
        return False
    for w in words[1:]:
        quoted, inside = False, None
        for c in w:
            if inside:
                if c == inside:
                    inside = None
            elif c in "'\"":
                inside, quoted = c, True
            elif c == ":":
                break
        text = w.replace("'", "").replace('"', "")
        if quoted and re.match(r"^[-" + _PS_DASHES + r"][^\W\d_]", text):
            return True
    return False


def _ps_remote(arg: str) -> bool:
    a = arg.lower().split(":", 1)[0]
    return a == "-cn" or (len(a) >= 2 and a.startswith("-")
                          and any(p.startswith(a) or a.startswith(p) for p in _PS_REMOTE_PARAMS))


#: Where a program named by its path is still the system's own reader:
#: folders only an administrator writes.
_SYSTEM_PROGRAMS = tuple(p.replace("\\", "/").lower().rstrip("/") + "/" for p in (
    os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32"),
    os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "SysWOW64"),
    os.environ.get("ProgramFiles", r"C:\Program Files"),
    os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"),
    "/usr/bin", "/bin", "/mingw64/bin", "/c/windows/system32", "/c/program files"))


def _the_system_program(raw: str) -> bool:
    """`ls`, `/usr/bin/grep`, `C:\\Windows\\System32\\findstr.exe`; not
    `.\\Get-Evil.ps1`, `tools\\cat.exe` or `C:\\Windows\\..\\repo\\cat.exe`,
    which run whatever they hold."""
    r = raw.replace("\\", "/")
    if "/" not in r:
        return True
    if any(s in (".", "..") for s in r.split("/")) or "~" in r:
        return False
    low = r.lower()
    folder = low.rsplit("/", 1)[0] + "/"
    # System32's own files, not its subfolders (some are writable by
    # everyone: spool\drivers\color, Tasks); Program Files wherever.
    return folder in _SYSTEM_PROGRAMS or any(
        low.startswith(p) for p in _SYSTEM_PROGRAMS if "program files" in p)


#: A MEMBER NAME AFTER ForEach-Object IS CALLED on each object (`% Kill`,
#: `& ForEach-Object Kill`, `-MemberName Delete`); only a script block, or a
#: `foreach (...)` loop, is read. Asked of the whole command: the statement
#: split drops the braces.
#: A member name in parentheses or quotes is still one (`% ('Del' + 'ete')`, `% ("Delete")`:
#: rev2 G7); only the `foreach (...)` LOOP, a keyword where a statement starts, takes `(`.
_PS_BLOCK_NEXT = r"(?!\s*(?:\{|-(?:process|begin|end)\s*\{))"
_PS_MEMBER_CALL = re.compile(
    r"(?:^|[|;&\n]\s*)(?:&\s*)?['\"]?(?:foreach-object|%)['\"]?(?![\w-])" + _PS_BLOCK_NEXT
    + r"|\|\s*(?:&\s*)?['\"]?foreach['\"]?(?![\w-])" + _PS_BLOCK_NEXT
    + r"|(?:^|[;&\n]\s*)(?:&\s*['\"]?foreach['\"]?|['\"]foreach['\"]?)(?![\w-])" + _PS_BLOCK_NEXT
    + r"|(?:^|[;&\n]\s*)foreach(?![\w-])(?!\s*\()" + _PS_BLOCK_NEXT, re.IGNORECASE)

#: A VARIABLE THAT IS A FILE, anywhere in a PowerShell command, in any
#: argument or string: `${C:\x}`, `${FileSystem::\\host\x}`, `$C:x`. A
#: variable's own name, scope or `env:` is not.
_PS_SCOPES = r"(?:global|script|local|private|env|using)"
_PS_PATH_VARIABLE = re.compile(
    r"\$\{(?!(?:" + _PS_SCOPES + r":)?[A-Za-z_]\w*\})"
    r"|\$(?!" + _PS_SCOPES + r":)[A-Za-z_]\w*:(?!:)", re.IGNORECASE)


#: PowerShell's other parameter dashes: `–ComputerName` is `-ComputerName`.
_PS_DASHES = "‐‑‒–—―−﹘﹣－"
#: Readers whose arguments are files. One built from a variable or an
#: expression (`$HOME\.ssh\x`, `(Join-Path ...)`, `@(...)`) names a path
#: nobody can check here.
_PS_FILE_READERS = re.compile(
    r"(?:^|[;|&({=\n])\s*&?\s*['\"]?(?:get-content|gc|cat|type|get-childitem|gci|ls|dir|get-item|gi|"
    r"get-itemproperty|get-itempropertyvalue|select-string|sls|test-path|resolve-path|"
    r"get-filehash|format-hex|get-acl|import-csv|head|tail|grep|rg|wc|sort|less|more|"
    r"sha256sum|md5sum|od|xxd|nl)(?![\w-])([^|;\n}]*)", re.IGNORECASE)


def _ps_unverifiable(command: str) -> bool:
    """A PowerShell command whose meaning cannot be checked here, so none of
    it is read as allowed: refuse what cannot be verified, rather than
    recognise each way of saying it."""
    if any(q in command for q in _PS_SMART_QUOTES):
        return True
    # THE STOP-PARSING TOKEN `--%` passes the rest of its segment as it stands: a `#`, `<#` or
    # quote after it opens nothing (`echo --% # | % { Remove-Item ..\v }` removes; permsec F5
    # round). Any dash pair, as PowerShell reads its dashes.
    if re.search(r"[-" + _PS_DASHES + r"]{2}%", command):
        return True
    # a long dash starting a word is a parameter; "Done — ok" is prose
    if re.search(r"(?:^|\s)[" + _PS_DASHES + r"][A-Za-z]", command):
        return True
    if _PS_MEMBER_CALL.search(command) or _PS_PATH_VARIABLE.search(command):
        return True
    if "::" in command:                       # a provider path, a static member
        return True
    bare = re.sub(r"'[^']*'", "''", command)  # single-quoted text is literal
    if "`" in re.sub(r"\"(?:[^\"`]|`.)*\"", '""', bare):
        return True                           # an escape outside a string: `Win32_Pro`duct`
    # SPLATTING passes parameters nobody sees here (`Get-Service @p`, with
    # `ComputerName` in `$p`)
    if re.search(r"(?<![\w'\"@])@[A-Za-z_]\w*", bare):
        return True
    return any(re.search(r"[$(@]", m.group(1)) for m in _PS_FILE_READERS.finditer(bare))


def _ps_words(words: list[str]) -> list[str]:
    """A PowerShell statement's arguments as PowerShell binds them: `-Path:x` is
    `-Path x`, and AN ARRAY IS ONE ARGUMENT however it is spaced (`a, b`, `a ,b`,
    `a , b` are `a,b`): its items are split only once it is bound (`_ps_items`), so
    `Set-Content a, ../x y` writes both `a` and `../x`."""
    merged: list[str] = []
    for w in words:
        if merged and (merged[-1].endswith(",") or w.startswith(",")) \
                and not re.match(r"^-[A-Za-z]\w*$", merged[-1]):
            merged[-1] += w
        else:
            merged.append(w)
    out = []
    for w in merged:
        m = re.match(r"^(-[A-Za-z]\w*):(.+)$", w)
        out += [m.group(1), m.group(2)] if m else [w]
    return out


def _ps_items(word: str) -> list[str]:
    r"""The items of a PowerShell array argument, quoted or not (`'a','\\host\x'` is two
    paths); `FileSystem::x` (or with its module) is `x`. A word that is not an array is
    its own one item."""
    items = re.findall(r"'[^']*'|\"[^\"]*\"|[^,]+", word) if "," in word else [word]
    return [re.sub(r"^(?:[\w.]+\\)?FileSystem::", "", q, flags=re.IGNORECASE)
            for q in items] or [word]

#: PowerShell's typographic quotes end and start strings as `"` and `'` do.
_PS_SMART_QUOTES = "\u201c\u201d\u201e\u2018\u2019\u201a\u201b"


#: Readers that read no directory: with no file argument they print, look
#: at the process table or filter the pipeline, so an unreported cwd is not
#: what they read.
PLACELESS = {
    "echo", "printf", "date", "whoami", "hostname", "uname", "true", "false",
    "sleep", "seq", "printenv", "pwd",
    "get-date", "start-sleep", "write-output", "write", "write-host",
    "out-string", "out-null", "format-table", "ft", "format-list", "fl",
    "select-object", "where-object", "?", "foreach-object", "%",
    "sort-object", "measure-object", "group-object", "compare-object",
    "convertfrom-json", "convertto-json", "get-process", "gps", "get-member", "gm",
    "get-command", "gcm", "get-help", "get-variable", "get-psdrive", "get-location",
    "get-ciminstance", "gcim", "get-wmiobject", "gwmi", "get-service", "gsv",
    "get-nettcpconnection", "get-host", "get-culture", "get-uptime", "get-computerinfo",
}


def _ps_value(word: str) -> bool:
    """A word that only computes in PowerShell: what `_PS_VALUE` matches, with
    any `.Name()` call one of `_PS_PURE_METHODS`."""
    if not _PS_VALUE.match(word):
        return False
    return all(m in _PS_PURE_METHODS for m in re.findall(r"\.([A-Za-z_]\w*)\(\)", word))


def _ps_invokes(command: str) -> bool:
    """Whether a PowerShell command could invoke something an expression
    does not show: a method call other than `_PS_PURE_METHODS`, the call
    operator `&` (not a `2>&1` redirect), dot-sourcing, or a static
    `[type]::Method(` call. The statement split drops `(`, `)` and `&`, so
    this is asked of the whole command; where it is true, no expression in
    it is read as only computing."""
    for m in re.finditer(r"\.\s*([A-Za-z_]\w*)\s*\(", command):
        before = command[:m.start()].rstrip()
        if before.endswith(("]", ")")) or re.search(r"\$[\w?:{}]+(?:\[[^\]]*\]|\.[A-Za-z_]\w*)*$", before):
            if m.group(1) not in _PS_PURE_METHODS:
                return True
    if re.search(r"(?<![>&])&(?!&)", command.replace("2>&1", "")):
        return True
    if re.search(r"(?:^|[\s;|({])\.\s+[$'\"\w]", command):
        return True
    return "::" in command and bool(re.search(r"::\s*[A-Za-z_]\w*\s*\(", command))


#: Environment settings that change what a command runs or where it writes (the native
#: reader's `steering_assignment` holds the same).
_STEERING_NAMES = {
    "BASH_ENV", "ENV", "SHELLOPTS", "BASHOPTS", "PS4", "PROMPT_COMMAND", "IFS", "HOME",
    "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TMPDIR", "TMP", "TEMP", "PAGER", "EDITOR",
    "VISUAL", "LESSOPEN", "LESSCLOSE", "PYTHONSTARTUP", "PYTHONPYCACHEPREFIX", "PERL5OPT", "PERL5LIB", "RUBYOPT",
    # profiler maps, coverage and compile caches written where the setting says (rev2 K4)
    "PYTHONPERFSUPPORT", "PYTHON_PERF_JIT_SUPPORT", "NODE_V8_COVERAGE", "NODE_COMPILE_CACHE",
    "NODE_REPL_HISTORY", "DENO_INSTALL_ROOT", "BUN_INSTALL", "PYTHONUSERBASE",
    # a runtime's settings that name code it imports, or a place it writes (rev2 run 19's
    # enumeration): warning categories and breakpoint hooks are imported, -i reads stdin
    "PYTHONWARNINGS", "PYTHONBREAKPOINT", "PYTHONINSPECT", "PYTHON_PRESITE", "PYTHONPLATLIBDIR",
    "PYTHON_HISTORY", "NODE_REDIRECT_WARNINGS", "DENO_V8_FLAGS", "DENO_WEBGPU_TRACE",
    "DENO_REPL_HISTORY", "BUN_INSPECT", "BUN_INSPECT_CONNECT_TO", "BUN_INSPECT_PRELOAD",
    "COMSPEC", "GNUPGHOME", "SHELL", "ZDOTDIR", "INPUTRC", "MORE", "MANPAGER", "MANOPT",
    "BROWSER",
    # compilers, wrappers and flags a build tool runs or passes on (run 20's enumeration, T1)
    "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC", "RUSTDOC", "RUSTFLAGS", "RUSTDOCFLAGS",
    "GOFLAGS", "GOTOOLCHAIN", "GOPROXY", "GOENV", "GOROOT", "GOBIN", "GOCACHE", "GOMODCACHE",
    "GOEXPERIMENT", "CC", "CXX", "CPP", "LD", "AR", "AS", "FC", "CFLAGS", "CXXFLAGS",
    "CPPFLAGS", "LDFLAGS", "MAKEFLAGS", "GNUMAKEFLAGS", "MFLAGS", "MAKEFILES", "PYTEST_PLUGINS",
    "MAVEN_ARGS"}
_STEERING_PREFIXES = ("LD_", "DYLD_", "GIT_", "XDG_", "SSH_", "NPM_CONFIG_", "LESS",
                      "BUN_CONFIG_", "CARGO_", "CMAKE_", "DOTNET_", "NUGET_", "MSBUILD", "CGO_")
_STEERING_SUFFIXES = ("PATH", "PATHEXT", "_DIR", "_HOME", "_PREFIX", "_OPTIONS", "_OPTS",
                      "_PAGER", "_EDITOR", "ADDOPTS", "_CONFIG")


def _steering(assignment: str) -> bool:
    name = assignment.split("=", 1)[0].upper()
    return name in _STEERING_NAMES or name.startswith(_STEERING_PREFIXES) \
        or name.endswith(_STEERING_SUFFIXES)


def _short_flag(arg: str, flags: str) -> bool:
    """A single-dash option cluster that holds one of `flags` (`-sSO` holds `O`)."""
    return len(arg) > 1 and arg.startswith("-") and not arg.startswith("--") \
        and any(f in arg[1:] for f in flags)


def _option_values(args: list[str], short: str, long: tuple[str, ...]) -> tuple[list[str], int]:
    """The values a program's options are given -- `-o v`, `-ov`, `--output v`,
    `--output=v` -- and how many are missing at the end of the line."""
    values, missing, i = [], 0, 0
    while i < len(args):
        a = args[i]
        if a == "--":
            break
        if a.startswith("--"):
            name, eq, value = a[2:].partition("=")
            if _long_matches(name, long):
                if eq:
                    values.append(value)
                elif i + 1 < len(args):
                    values.append(args[i + 1])
                    i += 1
                else:
                    missing += 1
        elif len(a) > 1 and a.startswith("-"):
            cluster = a[1:]
            for k, flag in enumerate(cluster):
                if flag in short:
                    rest = cluster[k + 1:]
                    if rest:
                        values.append(rest)
                    elif i + 1 < len(args):
                        values.append(args[i + 1])
                        i += 1
                    else:
                        missing += 1
                    break
        i += 1
    return values, missing


_PS_PATH_PARAMETERS = ("path", "literalpath", "filepath", "destination", "newname",
                       "target", "destinationpath", "pspath", "lp")
#: parameters that take a value that is not a path written
_PS_VALUE_PARAMETERS = (
    "value", "encoding", "itemtype", "type", "include", "exclude", "filter", "credential",
    "stream", "width", "inputobject", "compressionlevel", "delimiter", "erroraction",
    "warningaction", "errorvariable", "warningvariable", "informationaction",
    "informationvariable", "outvariable", "outbuffer", "pipelinevariable", "ea", "wa", "ev",
    "wv", "infa", "iv", "ov", "ob", "pv")


def _ps_parameters(args: list[str], paths: tuple[str, ...]):
    """PowerShell's named parameters, as PowerShell binds them: any unambiguous prefix,
    `-Name value` or `-Name:value`. Returns (path values, positionals, -Name, missing)."""
    values, positional, name, missing, i = [], [], None, 0, 0
    literal = False
    while i < len(args):
        a = args[i]
        if a == "--" and not literal:
            # `--` ENDS THE PARAMETERS: what follows is positional (`Set-Content -- ../x y`)
            literal = True
        elif not literal and len(a) > 1 and a.startswith("-") and a[1].isalpha():
            param, colon, attached = a[1:].partition(":")
            param = param.lower()
            named = param == "name"
            is_path = any(p.startswith(param) for p in paths)
            is_value = any(p.startswith(param) for p in _PS_VALUE_PARAMETERS)
            if named or is_path or is_value:
                if colon:
                    given = attached
                else:
                    i += 1
                    given = args[i] if i < len(args) else None
                if named:
                    name = given
                elif is_path:
                    if given is None:
                        missing += 1
                    else:
                        values += _ps_items(given)
        else:
            positional.append(a)
        i += 1
    return values, positional, name, missing


def _writer_targets(prog: str, rest: list[str]) -> tuple[list[str], int]:
    """What a writer program writes: every operand of a POSIX writer (with the value of
    `--opt=value` and `cp -t<dir>`), or a PowerShell cmdlet's path parameters and
    positionals. Returns (targets, targets that cannot be read)."""
    targets: list[str] = []
    unknown = 0
    if prog in {"mkdir", "touch", "cp", "mv", "rm", "rmdir", "ln", "chmod", "unlink",
                "truncate", "patch"}:
        literal = False
        for a in rest:
            if literal or not a.startswith("-") or a == "-":
                targets.append(a)
            elif a == "--":
                literal = True
            elif "=" in a:
                targets.append(a.split("=", 1)[1])
            elif prog in ("cp", "mv", "ln") and not a.startswith("--") \
                    and "t" in a and a.index("t") + 1 < len(a):
                targets.append(a[a.index("t") + 1:])
            elif "/" in a or "\\" in a:
                unknown += 1
        if prog == "patch":
            unknown += 1                      # it writes the files its diff names
        return targets, unknown
    values, positional, name, missing = _ps_parameters(rest, _PS_PATH_PARAMETERS)
    targets = list(values)
    if prog in {"set-content", "sc", "add-content", "ac", "out-file"}:
        if not targets and positional:
            targets += _ps_items(positional[0])   # the second positional is a value
    else:
        for p in positional:
            targets += _ps_items(p)
    if prog in {"new-item", "ni"} and name is not None:
        targets = [os.path.join(t.strip("'\""), name.strip("'\"")) for t in targets]
    if prog in {"new-item", "ni"}:
        # A LINK'S TARGET is where later writes through it land (`New-Item -ItemType HardLink
        # -Path l -Value ../x`): unless the item is plainly a file or a directory, its value
        # is a path written.
        kind, link = None, []
        i = 0
        while i < len(rest):
            p, colon, attached = rest[i].partition(":")
            low = p.lower()
            if len(low) > 2 and low.startswith("-") and (
                    "-itemtype".startswith(low) or "-type".startswith(low)):
                kind = attached if colon else (rest[i + 1] if i + 1 < len(rest) else "")
                i += 0 if colon else 1
            elif len(low) > 2 and "-value".startswith(low):
                v = attached if colon else (rest[i + 1] if i + 1 < len(rest) else None)
                i += 0 if colon else 1
                if v is None:
                    missing += 1
                else:
                    link += _ps_items(v)
            i += 1
        plain = kind is None or shell_word(kind, True) is not None and \
            (shell_word(kind, True) or "").lower() in ("file", "directory", "dir")
        if not plain:
            targets += link
    return targets, missing


def _network_writes(prog: str, rest: list[str]) -> tuple[list[str], int, bool]:
    """A network program's own output files: (targets, missing, writes where it runs)."""
    positional = [a for a in rest if not a.startswith("-")]
    if prog == "curl":
        values, missing = _option_values(rest, "oDc", (
            "output", "output-dir", "dump-header", "cookie-jar", "trace", "trace-ascii",
            "stderr", "etag-save", "hsts", "alt-svc", "libcurl"))
        here = _long_given(rest, "remote-name", "remote-name-all", "remote-header-name") \
            or any(_short_flag(a, "OJ") for a in rest)
        return values, missing, here
    if prog == "wget":
        values, missing = _option_values(rest, "OPoa", (
            "output-document", "directory-prefix", "output-file", "append-output"))
        named = _long_given(rest, "output-document") or any(_short_flag(a, "O") for a in rest)
        return values, missing, not named and "--spider" not in rest
    if prog in ("invoke-webrequest", "iwr", "invoke-restmethod", "irm"):
        values, _, _, missing = _ps_parameters(rest, ("outfile",))
        return values, missing, False
    if prog == "start-bitstransfer":
        values, positional, _, missing = _ps_parameters(rest, ("destination",))
        return values + positional[1:], missing, False
    if prog in ("scp", "sftp", "rsync"):
        def remote(a: str) -> bool:
            head, colon, _ = a.partition(":")
            return bool(colon) and not (len(head) == 1 and head.isalpha()) \
                and not re.search(r"[\\/]", head)
        return [a for a in positional if not remote(a)], 0, False
    if prog == "gh":
        out = []
        for a in rest:
            value = a.split("=", 1)[1] if a.startswith("-") and "=" in a else (
                None if a.startswith("-") else a)
            if value is not None and _looks_like_path(value):
                out.append(value)
        values, missing = _option_values(rest, "D", ("dir",))
        return out + values, missing, False
    return [], 0, False


def _windows_sort_writes(rest: list[str]) -> tuple[list[str], int]:
    """WINDOWS `sort.exe` WRITES what its `/O[UTPUT]` names, and its working files where
    `/T[EMPORARY]` says: any prefix, any case, the value the next word (permsec follow-up 4;
    `sort.exe README.md /o ..\\s` wrote ..\\s). Read for every `sort`: which one runs is the
    PATH's choice."""
    named, missing = [], 0
    for i, a in enumerate(rest):
        low = a.strip("'\"").lower()
        if len(low) > 1 and low[0] == "/" and (
                "output".startswith(low[1:]) or "temporary".startswith(low[1:])):
            if i + 1 < len(rest):
                named.append(rest[i + 1])
            else:
                missing += 1
    return named, missing


def _reader_writes(prog: str, rest: list[str]) -> tuple[list[str], int]:
    """What a reader writes: `sort -o f`, `tree -o f`, `uniq in out`, `xxd in out`,
    `yq -i expr f`."""
    if prog == "sort":
        named, unnamed = _option_values(rest, "o", ("output",))
        windows, missing = _windows_sort_writes(rest)
        return named + windows, unnamed + missing
    if prog == "tree":
        return _option_values(rest, "o", ("output",))
    if prog in ("uniq", "xxd"):
        valued = ("-f", "-s", "-w") if prog == "uniq" else (
            "-c", "-g", "-l", "-o", "-s", "-n", "-cols", "-groupsize", "-len", "-seek",
            "-name")
        operands, i = [], 0
        while i < len(rest):
            if rest[i] in valued:
                i += 2
                continue
            if not rest[i].startswith("-"):
                operands.append(rest[i])
            i += 1
        return operands[1:], 0
    if prog == "yq" and (_long_given(rest, "inplace")
                         or any(a == "-i" or _short_flag(a, "i") for a in rest)):
        files = [a for a in rest if not a.startswith("-")]
        return files[1:], (0 if len(files) > 1 else 1)
    return [], 0


def _short_options(args: list[str], valued: str) -> list[str]:
    """The single-letter options a POSIX-style command line gives, clusters (`-avz`)
    included; a letter in `valued` takes the rest of its cluster, or the next word, as its
    value, which is not read for options. Stops at `--`."""
    out, i = [], 0
    while i < len(args):
        a = args[i]
        if a == "--":
            break
        if len(a) > 1 and a.startswith("-") and not a.startswith("--"):
            for k, flag in enumerate(a[1:]):
                out.append(flag)
                if flag in valued:
                    if k + 2 == len(a):
                        i += 1                # its value is the next word
                    break
        i += 1
    return out


def _long_matches(given: str, names) -> bool:
    """Whether a long option's name as given (`out` of `--out=x`) is one of `names`, or ANY
    PREFIX OF ONE: getopt_long and git's parse-options take an unambiguous prefix (`sort
    --out=f` is `--output=f`, `git rebase --exe` is `--exec`), and an ambiguous one is an
    error, so reading every prefix as the option only ever asks more (rev2 G3)."""
    return bool(given) and any(n.startswith(given) for n in names)


def _long_given(args: list[str], *names: str) -> bool:
    """Whether a `--name` or `--name=value` option is given, by any prefix of its name."""
    return any(a.startswith("--") and _long_matches(a[2:].partition("=")[0], names)
               for a in args)


def _reader_runs(prog: str, rest: list[str]) -> str | None:
    """WHY A RECOGNISED READER RUNS A PROGRAM OR WRITES, from its own options (the
    closed set read from each reader's manual, permsec 12-04): None when it only reads.
    The native reader's `reader_runs` holds the same."""
    if prog == "rg" and (_long_given(rest, "pre", "hostname-bin")):
        return "`rg --pre`/`--hostname-bin` runs a program"
    if prog == "ag" and _long_given(rest, "pager"):
        return "`ag --pager` runs a program"
    if prog == "fd" and (_long_given(rest, "exec", "exec-batch")
                         or set("xX") & set(_short_options(rest, "edtEScjo"))):
        return "`fd -x`/`-X` runs a program"
    if prog in ("less", "more") and any(a.startswith(("-", "+")) and a != "--" for a in rest):
        return f"`{prog}` options can write a log or run commands"
    if prog == "tree" and "R" in _short_options(rest, "LIPHTo"):
        return "`tree -R` writes a file in every directory"
    if prog == "sort" and (_long_given(rest, "compress-program", "temporary-directory")
                           or "T" in _short_options(rest, "kotST")):
        return "`sort` runs a compressor or writes temporary files where it is told"
    if prog == "date" and (_long_given(rest, "set") or "s" in _short_options(rest, "dfrIs")):
        return "`date -s` sets the clock"
    if prog == "hostname" and (_long_given(rest, "file", "boot")
                               or set("Fb") & set(_short_options(rest, "F"))
                               or any(not a.startswith("-") for a in rest)):
        return "`hostname` sets the machine's name"
    if prog == "file" and (_long_given(rest, "compile") or "C" in _short_options(rest, "mfFeP")):
        return "`file -C` writes a compiled magic file"
    if prog == "yq" and (_long_given(rest, "split-exp") or "s" in _short_options(rest, "Iops")):
        return "`yq -s` writes a file per document"
    if prog == "printf" and rest[:1] and rest[0].startswith("-v"):
        return "`printf -v` sets a shell variable"
    return None


def _network_runs(prog: str, rest: list[str]) -> str | None:
    """WHY A NETWORK PROGRAM RUNS A LOCAL PROGRAM, OR CONFIGURES ITSELF FROM A FILE, from its
    options: an ssh `ProxyCommand` or config file, an rsync remote shell, an scp/sftp program,
    netcat's `-e`, curl's `%output{}`, wget's config file, gh's own settings."""
    if prog in ("ssh", "scp", "sftp"):
        valued = {"ssh": "bcDEeFIiJLlmOopQRSWwB", "scp": "cFiJloPSX", "sftp": "BbcDFiJloPRSs"}[prog]
        hazard = {"ssh": "oFES", "scp": "oFS", "sftp": "oFSDb"}[prog]
        if set(hazard) & set(_short_options(rest, valued)):
            return f"`{prog}` runs a program or reads its settings from what it is given"
    if prog == "rsync" and (_long_given(rest, "rsh") or "e" in _short_options(rest, "eTBfM")):
        return "`rsync -e` runs a remote shell program"
    if prog in ("nc", "ncat", "netcat") and (
            _long_given(rest, "exec", "sh-exec", "lua-exec", "output", "hex-dump")
            or set("ecox") & set(_short_options(rest, "ecopsiwxXqgGIm"))):
        return f"`{prog}` runs a program for the connection, or logs it to a file"
    if prog == "curl":
        out, _ = _option_values(rest, "w", ("write-out",))
        if any("output" in v for v in out) or _long_given(rest, "engine"):
            return "curl writes or loads what its options name"
    if prog == "wget" and _long_given(rest, "config"):
        return "wget reads its settings from a file"
    if prog == "gh":
        words = [a for a in rest if not a.startswith("-")]
        if words[:1] and words[0] in ("config", "alias", "extension", "ext", "auth",
                                      "codespace", "cs") \
                and not (words[1:2] and words[1] in ("get", "list", "ls", "status", "token")):
            return f"`gh {words[0]}` changes gh's own settings or runs extensions"
    return None


#: PowerShell cmdlets (and aliases) that act on the items piped into them when no path is
#: named: `Get-ChildItem .. | Move-Item -Destination .` moves the parent's files.
_PS_PIPED_WRITERS = {"remove-item", "ri", "rm", "del", "erase", "rd", "rmdir", "move-item",
                     "mi", "mv", "move", "copy-item", "cpi", "cp", "copy", "rename-item", "rni",
                     "clear-content", "clc", "set-content", "sc", "add-content", "ac",
                     "new-item", "ni", "set-item", "si", "clear-item", "cli",
                     "set-itemproperty", "sp", "remove-itemproperty", "rp",
                     "new-itemproperty", "rename-itemproperty", "rnp",
                     "clear-itemproperty", "clp", "expand-archive", "compress-archive"}


#: The second path a piped writer takes, by name or position, which the pipe binds by property
#: name when it is not given.
_PS_PIPED_SECOND = {
    **dict.fromkeys(("copy-item", "cpi", "cp", "copy", "move-item", "mi", "mv", "move"),
                    "destination"),
    **dict.fromkeys(("rename-item", "rni"), "newname"),
    **dict.fromkeys(("expand-archive", "compress-archive"), "destinationpath"),
}


def _ps_piped_source(words: list[str]) -> bool:
    """A PowerShell writer at the receiving end of a pipe that leaves a path parameter for the
    pipe to bind: the piped objects say what it acts on, or WHERE IT WRITES -- a `Destination`
    or `NewName` property binds by name (`ConvertFrom-Json '{"Destination":"../x"}' |
    Copy-Item README.md`, rev2 G8) -- and that cannot be read here. New-Item takes its path,
    type and link target from the pipe."""
    if not words:
        return False
    prog = os.path.basename(words[0].lstrip("&").strip("'\"").replace("\\", "/")).lower()
    if prog.endswith(".exe"):
        prog = prog[:-4]
    if prog not in _PS_PIPED_WRITERS:
        return False
    if prog in ("new-item", "ni"):
        return True
    second = _PS_PIPED_SECOND.get(prog)
    have_path = have_second = False
    positionals, args, i = 0, words[1:], 0
    while i < len(args):
        a = args[i]
        if a == "--":
            positionals += len(args) - i - 1
            break
        if len(a) > 1 and a.startswith("-") and a[1].isalpha():
            name, colon, _ = a[1:].partition(":")
            name = name.lower()
            if any(p.startswith(name) for p in ("path", "literalpath", "pspath", "lp")):
                have_path = True
            elif second and second.startswith(name):
                have_second = True
            if not colon and (name == "name" or any(
                    p.startswith(name) for p in _PS_PATH_PARAMETERS + _PS_VALUE_PARAMETERS)):
                i += 1                        # its value
        else:
            positionals += 1                  # Path, then the second path, by position
        i += 1
    if positionals and not have_path:
        have_path, positionals = True, positionals - 1
    if positionals and second and not have_second:
        have_second = True
    return not have_path or bool(second) and not have_second


#: A JAVASCRIPT RUNTIME'S COMMAND LINE IS READ FROM A CLOSED LIST (rev2 K1/K2): only the forms
#: positively known run a workspace script or its tests; every other option, subcommand or
#: script ASKS -- an option not known may take a value (`node -r ./m.js --cpu-prof-dir=../y`)
#: or name a place written (`--heap-prof-dir`, `--redirect-warnings`, `--perf-basic-prof`'s
#: map), a subcommand may change operands or the runtime itself (`deno fmt ../x.ts`, `bun
#: create`, `deno upgrade`, `bun x`). The native reader holds the same lists
#: (`js_runtime_reading`). Each option is spelt exactly; those taking a value take the next
#: word unless written `--name=value`.
_NODE_FLAGS = frozenset({
    "--no-warnings", "--trace-warnings", "--trace-deprecation", "--trace-uncaught",
    "--trace-exit", "--throw-deprecation", "--no-deprecation", "--pending-deprecation",
    "--enable-source-maps", "--preserve-symlinks", "--preserve-symlinks-main",
    "--experimental-strip-types", "--experimental-transform-types",
    "--no-experimental-strip-types", "--experimental-vm-modules", "--experimental-require-module",
    "--experimental-detect-module", "--no-experimental-detect-module", "--expose-gc",
    "--frozen-intrinsics", "--no-addons", "--disallow-code-generation-from-strings",
    "--zero-fill-buffers", "--watch", "--watch-preserve-output", "--test", "--test-only"})
_NODE_VALUED = frozenset({
    "-r", "--require", "--import", "--loader", "--experimental-loader", "-C", "--conditions",
    "--title", "--input-type", "--disable-warning", "--stack-size", "--max-old-space-size",
    "--max-semi-space-size", "--unhandled-rejections", "--watch-path", "--test-name-pattern",
    "--test-skip-pattern", "--test-reporter", "--test-concurrency", "--test-timeout"})
#: deno's options for `run`, a script and `test`; `--allow-*`/`--deny-*`/`--unstable-*` take
#: their value only as `=value`.
_DENO_FLAGS = frozenset({
    "-A", "-R", "-W", "-N", "-E", "-S", "-q", "--quiet", "--no-check", "--check", "--unstable",
    "--no-prompt", "--no-remote", "--no-npm", "--cached-only", "--no-lock", "--no-config",
    "--watch", "--no-clear-screen"})
#: deno's permission options, each named (`--allow-scripts` runs installed packages' lifecycle
#: scripts: not listed, so it asks); `--unstable-*` features by prefix.
_DENO_PERMISSIONS = ("read", "write", "net", "env", "sys", "run", "ffi", "hrtime", "all",
                     "import")
_DENO_PREFIXES = tuple([f"--allow-{p}" for p in _DENO_PERMISSIONS]
                       + [f"--deny-{p}" for p in _DENO_PERMISSIONS] + ["--unstable-"])
#: The options whose VALUE IS CODE the runtime loads before the script (rev2 L1): it must be a
#: local path inside the workspace, as the script must; inline code (`data:`), a URL or an
#: installed package's name asks. node's test reporters by their built-in names load no code.
_JS_CODE_VALUED = frozenset({"-r", "--require", "--import", "--loader", "--experimental-loader",
                             "--preload", "--test-reporter"})
_NODE_REPORTERS = frozenset({"spec", "tap", "dot", "junit", "lcov"})
_DENO_TEST_FLAGS = _DENO_FLAGS | {"--fail-fast", "--parallel", "--doc"}
_DENO_TEST_VALUED = frozenset({"--filter"})
#: bun's options for `run` and a script, and for `test`.
_BUN_FLAGS = frozenset({"--bun", "--silent", "--smol", "--watch", "--hot", "--no-install",
                        "--if-present"})
_BUN_VALUED = frozenset({"-r", "--preload"})
_BUN_TEST_FLAGS = frozenset({"--bail", "--only", "--todo", "--watch"})
_BUN_TEST_VALUED = frozenset({"--timeout", "-t", "--test-name-pattern", "--rerun-each"})
#: bun's package-manager subcommands: `install`, as npm's are.
_BUN_INSTALL = frozenset({"install", "i", "add", "a", "remove", "rm", "update", "link", "unlink"})
#: A script file a runtime runs by its name alone (`bun x.ts`, `deno x.ts`).
_JS_SCRIPT_EXTS = (".js", ".mjs", ".cjs", ".jsx", ".ts", ".mts", ".cts", ".tsx")


def _js_options(rest: list[str], k: int, flags, valued, prefixes=(),
                whole: bool = False, code: list | None = None) -> tuple[int, str]:
    """Read known options from `rest[k]` on: `(index of the first operand, "")`, or `(index,
    the option not known)`. `--` and `-` are operands. With `whole`, every word is read (a
    test runner's options may follow its operands) and the index is `len(rest)`. Into `code`
    go the words that NAME CODE it loads: the value of each option in `_JS_CODE_VALUED`
    (one that is not a local path is returned as not known: rev2 L1) and, with `whole`, each
    operand (test files, and every word after `--`)."""
    while k < len(rest):
        a = rest[k]
        if a == "--":
            if whole:
                if code is not None:
                    code.extend(rest[k + 1:])
                return len(rest), ""
            return k, ""
        if a == "-" or not a.startswith("-"):
            if not whole:
                return k, ""
            if code is not None:
                code.append(a)
            k += 1
            continue
        name, eq, value = a.partition("=")
        if name in valued:
            if not eq:
                k += 1                        # its value is the next word
                value = rest[k] if k < len(rest) else None
            if code is not None and name in _JS_CODE_VALUED:
                plain = shell_word(value, _READING_POWERSHELL.get()) if value is not None \
                    else None
                if name == "--test-reporter" and plain in _NODE_REPORTERS:
                    pass                      # a built-in reporter: no code is loaded
                elif not plain or not _js_module_path(plain):
                    return k, f"{name} {value}" if value is not None else name
                else:
                    code.append(value)
        elif not (a in flags or any(name == p or p.endswith("-") and name.startswith(p)
                                    for p in prefixes)):
            return k, a                       # a name in `prefixes` takes `=value`; `x-` is a prefix
        k += 1
    return k, ""


def _js_local_script(word: str) -> bool:
    """A script named by a local path, not a URL or a package specifier (`npm:x`, `jsr:x`,
    `https://...`, `data:`): only a Windows drive may hold a colon. The word is read as the
    shell reads it (a quoted `"C:\\ws\\x.js"` is a local path)."""
    word = shell_word(word, _READING_POWERSHELL.get()) or ""
    return ":" not in word or bool(re.match(r"^[A-Za-z]:[\\/]", word)) and ":" not in word[2:]


def _js_module_path(word: str) -> bool:
    """A module a runtime loads by an option (`-r`, `--import`, `--preload`, ...) named BY A
    PATH, as the runtimes read a specifier: `./`, `../`, `/`, `\\`, `~/` or a drive. A bare
    name (`tsx`) is an installed package's code; `file:`/`data:`/a URL is not a local path."""
    return bool(re.match(r"^(?:\.{1,2}(?:[\\/]|$)|[\\/]|~[\\/]|[A-Za-z]:[\\/])", word)) \
        and _js_local_script(word)


def _js_runtime(prog: str, rest: list[str]) -> tuple[str, str, list[str]]:
    """What a node/deno/bun command line does, from the closed list above: `("run", "")` for a
    local script, `("test", "")`, `("read", "")` for the version, `("install", "")` for bun's
    package manager, `("build", "")` for `bun run <package script>` (as `npm run`), or
    `("other", why)`; with THE WORDS NAMING THE CODE IT RUNS (the script, each preloaded or
    imported module, test files), each of which must be inside the workspace (rev2 L2)."""
    code: list[str] = []
    if rest and rest[0] in ("--version", "-v"):
        return "read", "", []
    if any(a in ("-e", "-p", "--eval", "--print") for a in rest):
        return "other", "inline JavaScript", []
    if prog == "node":
        if "--test" in rest:
            k, bad = _js_options(rest, 0, _NODE_FLAGS, _NODE_VALUED, whole=True, code=code)
            return ("other", f"the node option `{bad}` is not read here", []) if bad \
                else ("test", "", code)
        k, bad = _js_options(rest, 0, _NODE_FLAGS, _NODE_VALUED, code=code)
        if bad:
            return "other", f"the node option `{bad}` is not read here", []
        if k < len(rest) and rest[k] == "--":
            k += 1
        if k >= len(rest):
            return "other", "an interactive interpreter", []
        script = rest[k]
        if script == "-" or script in ("inspect", "debug"):
            return "other", f"`node {script}`", []
        return ("run", "", [*code, script]) if _js_local_script(script) \
            else ("other", f"`{script}` is not a local script", [])
    flags, valued, prefixes = ((_DENO_FLAGS, frozenset(), _DENO_PREFIXES) if prog == "deno"
                               else (_BUN_FLAGS, _BUN_VALUED, ()))
    k, bad = _js_options(rest, 0, flags, valued, prefixes, code=code)
    if bad:
        return "other", f"the {prog} option `{bad}` is not read here", []
    if k >= len(rest) or rest[k] in ("-", "--"):
        return "other", f"`{prog}` without a script", []
    word = rest[k]
    if word == "test":
        tflags, tvalued = ((_DENO_TEST_FLAGS, _DENO_TEST_VALUED) if prog == "deno"
                           else (_BUN_TEST_FLAGS, _BUN_TEST_VALUED))
        _, bad = _js_options(rest, k + 1, tflags, tvalued, prefixes if prog == "deno" else (),
                             whole=True, code=code)
        return ("other", f"the {prog} test option `{bad}` is not read here", []) if bad \
            else ("test", "", code)
    if prog == "bun" and word in _BUN_INSTALL:
        return "install", "", []
    if word == "run":
        k, bad = _js_options(rest, k + 1, flags, valued, prefixes, code=code)
        if bad:
            return "other", f"the {prog} option `{bad}` is not read here", []
        if k < len(rest) and rest[k] == "--":
            k += 1
        if k >= len(rest) or rest[k] == "-":
            return "other", f"`{prog} run` without a script", []
        script = rest[k]
        if prog == "bun" and not script.lower().endswith(_JS_SCRIPT_EXTS) \
                and "/" not in script and "\\" not in script:
            # a package.json script or a package's program, as `npm run` reads it
            return ("build" if script.startswith("build") else "test"), "", code
        return ("run", "", [*code, script]) if _js_local_script(script) \
            else ("other", f"`{script}` is not a local script", [])
    if word.lower().endswith(_JS_SCRIPT_EXTS) and _js_local_script(word):
        return "run", "", [*code, word]
    return "other", f"`{prog} {word}` is not read here", []


def _bun_package_script(rest: list[str]) -> str | None:
    """`bun [options] run [options] [--] <name>` with a bare `<name>`: the package.json script it
    means. bun runs that script, or, when the package.json has none, `node_modules/.bin/<name>`
    (an installed package's program) or a file of that name (permsec follow-up): None otherwise."""
    k, bad = _js_options(rest, 0, _BUN_FLAGS, _BUN_VALUED, (), code=[])
    if bad or k >= len(rest) or rest[k] != "run":
        return None
    k, bad = _js_options(rest, k + 1, _BUN_FLAGS, _BUN_VALUED, (), code=[])
    if bad:
        return None
    if k < len(rest) and rest[k] == "--":
        k += 1
    if k >= len(rest) or rest[k] == "-":
        return None
    script = rest[k]
    if script.lower().endswith(_JS_SCRIPT_EXTS) or "/" in script or "\\" in script:
        return None
    return script


# ---- T1 (run 20's enumeration): EVERY WORD of a tester's, builder's, package manager's, cargo's,
# go's or dotnet's line that can name a place or code. Such a line is `test`/`build` only when
# (1) every piece of every word that names a place (`../y`, `--outDir=../y`, `/p:OutDir=../y`,
# `--inject:../x.js`, `@../args.rsp`, `$OUT`) resolves inside the workspace, as where it runs
# must; (2) no option that runs other code, inline code or acts remotely is given (the lists
# below), and a code-naming option's value is a built-in name or a local path (checked by 1);
# (3) a package manager runs the workspace's own package.json script. Anything else asks.

#: What separates the pieces of a word: an option's value, a list, a quoted part.
_PIECES = re.compile(r"[=;,\s\"'()\[\]{}<>|]+")
#: Options (as spelt before `=`/`:`) that run code from elsewhere, inline code, or act remotely:
#: the line asks, whatever their value.
_TOOL_ASK_OPTIONS = {
    "make": {"--eval", "-E"},
    "cmake": {"-E", "-P", "--install"},
    "ctest": {"-D", "--dashboard", "-M", "--test-model", "-T", "--test-action", "--extra-submit",
              "--submit-index", "-S", "-SP", "--script", "--script-new-process",
              "--build-and-test", "--build-generator"},
    "go": {"-exec", "-toolexec", "-vettool", "--exec", "--toolexec", "--vettool"},
    "cargo": {"--config"},
    "pylint": {"--init-hook", "--load-plugins"},
    "mypy": {"--python-executable"},
    "tox": {"-x", "--override"},
    "mocha": {"--node-option", "-n"},
    "msbuild": {"-logger", "/logger", "-l", "/l", "-distributedlogger", "/distributedlogger",
                "-dl", "/dl"},
    "npm": {"--node-options", "--script-shell", "--userconfig", "--globalconfig", "--prefix",
            "-C", "--dir", "--cwd", "--cache", "-g", "--global", "--location"},
}
_TOOL_ASK_OPTIONS["dotnet"] = _TOOL_ASK_OPTIONS["msbuild"]
_TOOL_ASK_OPTIONS["yarn"] = _TOOL_ASK_OPTIONS["pnpm"] = _TOOL_ASK_OPTIONS["npm"]
_TOOL_ASK_OPTIONS["py.test"] = _TOOL_ASK_OPTIONS.get("pytest", set())
#: Options whose VALUE IS CODE the tool loads: a built-in name (listed) or a local path (which
#: (1) checks); an installed package's name or inline code asks. A configuration file option
#: (`-c`, `--config`, `--rulesdir`) names a file or folder, which (1) checks as a place.
_TOOL_CODE_OPTIONS = {
    "pytest": ({"-p"}, set()),          # `-p no:x` only disables a plugin: allowed below
    "mocha": ({"-r", "--require", "-u", "--ui", "-R", "--reporter", "--loader"},
              {"bdd", "tdd", "qunit", "exports", "spec", "dot", "nyan", "tap", "landing", "list",
               "progress", "json", "json-stream", "min", "doc", "markdown", "xunit", "base"}),
    "jest": ({"--testRunner", "--testEnvironment", "--env", "--reporters", "--setupFiles",
              "--setupFilesAfterEnv", "--globalSetup", "--globalTeardown", "--transform",
              "--resolver", "--snapshotResolver", "--testSequencer", "--watchPlugins", "--preset",
              "--runner", "--testResultsProcessor", "--moduleLoader", "--dependencyExtractor"},
             {"node", "jsdom", "default", "summary", "github-actions"}),
    "vitest": ({"--reporter", "--environment", "--globalSetup", "--setupFiles", "--pool",
                "--typecheck.checker"},
               {"default", "verbose", "dot", "json", "junit", "html", "tap", "tap-flat", "basic",
                "hanging-process", "github-actions", "blob", "node", "jsdom", "happy-dom",
                "edge-runtime", "threads", "forks", "vmThreads", "vmForks", "tsc", "vue-tsc"}),
    "eslint": ({"--plugin", "--parser", "-f", "--format"},
               {"stylish", "json", "json-with-metadata", "html", "compact", "unix", "tap",
                "checkstyle", "junit", "visualstudio", "table", "codeframe"}),
    "prettier": ({"--plugin", "--parser"},
                 {"babel", "babel-flow", "babel-ts", "flow", "typescript", "espree", "meriyah",
                  "acorn", "css", "less", "scss", "json", "json5", "jsonc", "json-stringify",
                  "graphql", "markdown", "mdx", "vue", "yaml", "glimmer", "html", "angular",
                  "lwc"}),
    "rollup": ({"-p", "--plugin", "--configPlugin"}, set()),
    "dotnet": ({"--logger"}, {"trx", "console", "html"}),
}
_TOOL_CODE_OPTIONS["py.test"] = _TOOL_CODE_OPTIONS["pytest"]
#: yarn's and pnpm's own commands (any other word runs a package.json script of that name, or an
#: installed package's program when there is none): those not read as test/build/read/install ask.
_YARN_PNPM_COMMANDS = frozenset({
    "add", "audit", "autoclean", "bin", "cache", "cat-file", "cat-index", "check", "ci",
    "clean-install", "completion", "config", "constraints", "create", "dedupe", "deploy", "dlx",
    "doctor", "env", "exec", "explain", "fetch", "find-hash", "generate-lock-entry", "global",
    "help", "i", "ignored-builds", "approve-builds", "import", "info", "init", "install",
    "install-test", "it", "licenses", "link", "list", "login", "logout", "ls", "node", "npm",
    "outdated", "owner", "pack", "patch", "patch-commit", "patch-remove", "plugin", "policies",
    "prune", "publish", "rb", "rebuild", "recursive", "remove", "rm", "root", "run", "sbom",
    "search", "self-update", "server", "set", "setup", "stage", "start", "store", "tag", "team",
    "test", "t", "tst", "unlink", "unplug", "up", "update", "upgrade", "upgrade-interactive",
    "version", "versions", "why", "workspace", "workspaces", "restart", "stop", "x"})
#: maven's lifecycle phases a build runs (`install` publishes to the user's local repository:
#: read as installing; `deploy`/`site-deploy` and every plugin goal `x:y` ask).
_MVN_PHASES = frozenset({
    "validate", "initialize", "generate-sources", "process-sources", "generate-resources",
    "process-resources", "compile", "process-classes", "generate-test-sources",
    "process-test-sources", "generate-test-resources", "process-test-resources", "test-compile",
    "process-test-classes", "test", "prepare-package", "package", "pre-integration-test",
    "integration-test", "post-integration-test", "verify", "clean", "pre-clean", "post-clean"})
#: go's build and test flags that take the next word as their value.
_GO_VALUED = frozenset({
    "o", "p", "C", "asmflags", "buildmode", "buildvcs", "compiler", "gccgoflags", "gcflags",
    "installsuffix", "ldflags", "mod", "modfile", "overlay", "pgo", "pkgdir", "tags", "covermode",
    "coverpkg", "coverprofile", "cpuprofile", "memprofile", "memprofilerate", "blockprofile",
    "blockprofilerate", "mutexprofile", "mutexprofilefraction", "trace", "outputdir", "run",
    "skip", "bench", "benchtime", "count", "cpu", "list", "parallel", "timeout", "shuffle",
    "fuzz", "fuzztime", "fuzzminimizetime", "fuzzcachedir", "testlogfile", "exec", "toolexec",
    "vettool", "json"})


def _option_name(word: str, prog: str) -> str | None:
    """The option a word spells (before `=`, or `:` for msbuild/esbuild switches), or None for
    an operand."""
    if word.startswith("-") and word not in ("-", "--"):
        return re.split(r"[=:]", word, 1)[0]
    if prog in ("msbuild", "dotnet") and re.match(r"^/[A-Za-z][\w.-]*(?:[:=]|$)", word):
        return re.split(r"[=:]", word, 1)[0]
    return None


def _place_pieces(word: str, prog: str) -> tuple[list[str], bool]:
    """The pieces of one (unquoted) word that name a place, and whether the word is read at all
    (False: an option with a path attached to its name, `-I../x`, `-C../other`)."""
    name = _option_name(word, prog)
    body = word
    if name is not None:
        if re.search(r"[\\/~]|\.\.", name[1:]):
            return [], False
        body = word[len(name) + 1:] if len(word) > len(name) else ""
    elif body.startswith("@"):
        body = body[1:]                     # a response file
    out = []
    for piece in _PIECES.split(body):
        parts = piece.split(":")
        merged: list[str] = []
        for part in parts:
            if merged and re.fullmatch(r"[A-Za-z]", merged[-1]) and part[:1] in ("\\", "/") \
                    and len(merged) == 1:
                merged[-1] += ":" + part    # a drive: `C:\x`
            else:
                merged.append(part)
        for p in merged:
            if not p:
                continue
            if p in ("..", "~") or p.startswith(("../", "..\\", "~")) or "/" in p \
                    or "\\" in p or "$" in p or "`" in p or re.search(r"%\w+%", p) \
                    or re.match(r"^[A-Za-z]:[\\/]", p):
                out.append(p)
    return out, True


def _package_script(cwd: str | None, name: str | None) -> tuple[str | None, bool]:
    """The directory whose package.json a package manager reads (the nearest above `cwd` holding
    a package.json or node_modules, as npm finds it), and whether it has the script `name`."""
    d = cwd
    while d:
        if os.path.isfile(os.path.join(d, "package.json")) \
                or os.path.isdir(os.path.join(d, "node_modules")):
            if name is None:
                return d, True
            try:
                with open(os.path.join(d, "package.json"), encoding="utf-8") as f:
                    scripts = json.load(f).get("scripts") or {}
            except (OSError, ValueError, AttributeError):
                return d, False
            return d, isinstance(scripts, dict) and name in scripts
        parent = os.path.dirname(d)
        if parent == d:
            break
        d = parent
    return None, False


#: maven and gradle options that take the next word as their value (not a goal or task).
_MVN_VALUED = frozenset({"-pl", "--projects", "-P", "--activate-profiles", "-f", "--file", "-s",
                         "--settings", "-gs", "--global-settings", "-t", "--toolchains", "-gt",
                         "--global-toolchains", "-T", "--threads", "-rf", "--resume-from", "-l",
                         "--log-file", "-b", "--builder", "-D", "--define"})
_GRADLE_VALUED = frozenset({"-x", "--exclude-task", "-P", "--project-prop", "-D",
                            "--system-prop", "-p", "--project-dir", "-b", "--build-file", "-c",
                            "--settings-file", "-g", "--gradle-user-home", "-I", "--init-script",
                            "--project-cache-dir", "--max-workers", "--priority", "--console",
                            "--warning-mode", "--include-build", "-M", "--write-verification-metadata"})


def _tool_words(prog: str, rest: list[str], cwd: str | None,
                powershell: bool) -> tuple[str, list[str]]:
    """T1: `(why it asks, [])`, or `("", the place words that must be inside the workspace)`, for
    a tester's/builder's/package manager's/cargo/go/dotnet line already read as test/build."""
    words = []
    for raw in rest:
        w = shell_word(raw, powershell)
        if w is None:
            return f"the word `{raw}` is not read here", []
        words.append(w)
    tool = prog
    if prog == "npx":
        k = 0
        while k < len(words) and words[k].startswith("-"):
            if words[k] not in ("-y", "--yes", "--no", "-q", "--quiet", "--no-install",
                                "--prefer-offline", "--offline"):
                return f"the npx option `{words[k]}` is not read here", []
            k += 1
        spec = words[k] if k < len(words) else ""
        if not re.fullmatch(r"(?:@[\w.-]+/)?[\w.-]+(?:@[\w.^~<>=*-]+)?", spec):
            return f"`npx {spec}` is not a plain tool name", []
        tool = spec[:spec.index("@", 1)] if "@" in spec[1:] else spec
        tool = tool.lower()
        words = words[k + 1:]
    ask = _TOOL_ASK_OPTIONS.get(tool, set())
    code_opts, builtins = _TOOL_CODE_OPTIONS.get(tool, (set(), set()))
    colon_switches = tool in ("msbuild", "dotnet")
    places: list[str] = []
    k = 0
    while k < len(words):
        w = words[k]
        name = _option_name(w, tool)
        if name is not None:
            # a short option with its value attached (`-pevil`, `-Ex`) is that option
            attached = None
            if not colon_switches and not w.startswith("--"):
                attached = next((s for s in (*ask, *code_opts) if len(s) == 2
                                 and w.startswith(s) and len(w) > 2), None)
            if name in ask or attached in ask:
                return f"`{tool} {name}` runs other code or acts elsewhere", []
            opt = name if name in code_opts else attached if attached in code_opts else None
            if opt is not None:
                if opt == attached and opt != name:
                    value = w[2:].lstrip("=")
                elif "=" in w:
                    value = w.split("=", 1)[1]
                elif colon_switches and ":" in w:
                    value = w.split(":", 1)[1]
                else:
                    value = words[k + 1] if k + 1 < len(words) else ""
                if tool == "dotnet":
                    value = value.split(";", 1)[0]
                if not (value in builtins or tool in ("pytest", "py.test")
                        and value.startswith("no:") or _js_module_path(value)):
                    return f"`{tool} {opt} {value}` loads code that is not the workspace's", []
            if tool == "jest" and name in ("--config", "-c"):
                value = w.split("=", 1)[1] if "=" in w else \
                    (words[k + 1] if k + 1 < len(words) else "")
                if value.lstrip().startswith("{"):
                    return "`jest --config` with inline settings", []
            if tool == "rollup" and name in ("-c", "--config"):
                value = w.split("=", 1)[1] if "=" in w else \
                    (words[k + 1] if k + 1 < len(words) else "")
                if value.startswith("node:"):
                    return "`rollup --config node:` loads a package's configuration", []
        elif tool == "make" and re.match(r"^[A-Za-z_.][\w.]*[+:?!]?=", w):
            var, value = w.split("=", 1)
            if var.rstrip("+:?!") in ("SHELL", "MAKESHELL", ".SHELLFLAGS", "MAKEFLAGS",
                                      "MAKEFILES", "GNUMAKEFLAGS", "MFLAGS") \
                    or re.search(r"[\s$`;&|()<>{}'\"\\]", value):
                return f"`make {var}=...` sets a command", []
        pieces, readable = _place_pieces(w, tool)
        if not readable:
            return f"the option `{w}` is not read here", []
        places += pieces
        k += 1
    why, more = _tool_operands(tool, words, cwd)
    if why:
        return why, []
    return "", places + more


def _plain_operands(words: list[str], valued: frozenset) -> list[str]:
    """The words that are not options nor an option's value (the next word of a `valued` one)."""
    out, k = [], 0
    while k < len(words):
        w = words[k]
        if w.startswith("-"):
            if "=" not in w and w in valued:
                k += 1
        else:
            out.append(w)
        k += 1
    return out


def _tool_operands(tool: str, words: list[str], cwd: str | None) -> tuple[str, list[str]]:
    """The per-tool reading of what a line asks the tool to do (T1 (2)-(3)): `("", more places)`
    or `(why it asks, [])`."""
    if tool == "go":
        k = 0
        while k < len(words):
            w = words[k]
            if w in ("-args", "--args"):
                break                         # what follows goes to the test binary
            if w.startswith("-"):
                if "=" not in w and w.lstrip("-") in _GO_VALUED:
                    k += 1
            elif "@" in w or w in ("all", "std", "cmd") \
                    or not w.startswith((".", "/", "\\")) and "/" in w \
                    and "." in w.split("/", 1)[0]:
                return f"`go ... {w}` names a module that is not the workspace's", []
            k += 1
        return "", []
    if tool == "mvn":
        if any(w.startswith("-Dexec.") for w in words) \
                or any(a == "-D" and b.startswith("exec.") for a, b in zip(words, words[1:])):
            return "`mvn -Dexec.*` names a program", []
        for w in _plain_operands(words, _MVN_VALUED):
            if w == "install":
                return "`mvn install` installs into the user's repository", []
            if w not in _MVN_PHASES:
                return f"the maven goal `{w}` is not read here", []
        return "", []
    if tool == "gradle":
        for w in _plain_operands(words, _GRADLE_VALUED):
            if re.search(r"(?i)publish|upload|deploy|release|wrapper", w):
                return f"the gradle task `{w}` publishes or downloads", []
        return "", []
    if tool == "webpack":
        ops = _plain_operands(words, frozenset({"-c", "--config", "--env", "--mode", "-o",
                                                "--output-path", "--entry", "--name"}))
        if ops[:1] and ops[0] in ("init", "loader", "plugin", "create", "new", "c", "n",
                                  "l", "p", "i"):
            return f"`webpack {ops[0]}` generates from a template", []
        return "", []
    if tool in ("npm", "yarn", "pnpm"):
        return _package_manager_words(tool, words, cwd)
    if tool == "coverage" and "-m" in words:
        mod = words[words.index("-m") + 1] if words.index("-m") + 1 < len(words) else ""
        if mod.split(".")[0] not in ("pytest", "unittest", "doctest"):
            return f"`coverage -m {mod}` runs a module not read here", []
    return "", []


def _package_manager_words(tool: str, words: list[str], cwd: str | None) -> tuple[str, list[str]]:
    """npm/yarn/pnpm: only a run of the workspace's own package.json script (`test`, `start`,
    `run <name>`, yarn's/pnpm's `<name>`) is test/build, and the package.json it reads must be
    inside (a place). Every other command of theirs asks (run 20's enumeration: `npm explore`,
    `npm unpublish`, `yarn global add`, `yarn create`, `npm pack --pack-destination`, ...)."""
    operands = [w for w in words if not w.startswith("-")]
    sub = operands[0] if operands else ""
    if sub in ("test", "t", "tst", "start", "restart", "stop"):
        name = None if tool == "npm" else {"t": "test", "tst": "test"}.get(sub, sub)
    elif sub in ("run", "run-script"):
        name = operands[1] if len(operands) > 1 else ""
        if not name:
            return f"`{tool} {sub}` without a script", []
        if tool == "npm":
            name = None
    elif tool != "npm" and sub and sub not in _YARN_PNPM_COMMANDS:
        name = sub
    else:
        return f"`{tool} {sub}` is not a run of the workspace's script", []
    where, has = _package_script(cwd, name)
    if name is not None and not has:
        return f"`{name}` is not a script of the workspace's package.json", []
    return "", [where] if where else []


#: The values of `-X` that only change how the interpreter runs, not what it writes or where
#: (`-X pycache_prefix=../y` writes the compiled files there; `-X perf` writes a map file):
#: any other value is not read here.
_PYTHON_X_OPTIONS = ("dev", "utf8", "importtime", "tracemalloc", "faulthandler", "showrefcount",
                     "warn_default_encoding", "no_debug_ranges", "frozen_modules",
                     "int_max_str_digits", "cpu_count", "gil", "context_aware_warnings",
                     "thread_inherit_context", "disable_remote_debug")


#: The interpreter's own one-letter options that take no value (CPython 3.8-3.14).
_PYTHON_FLAGS = set("bBdEhiIOPqRsSuvVx?")
#: Its long options: those that take no value, and the one that takes a value.
_PYTHON_LONG_FLAGS = ("version", "help", "help-env", "help-xoptions", "help-all")
_PYTHON_LONG_VALUED = ("check-hash-based-pycs",)


def _python_invocation(rest: list[str]) -> tuple[str, str, list[str]]:
    """What a Python command line runs, read from the interpreter's own options only, as
    CPython reads them: `("module", name, its arguments)`, `("script", path, its
    arguments)`, `("code", "", [])` for inline code (`-c`, `-Ic`, `-` = stdin), `("none",
    "", [])` for an interactive interpreter (or only `--version`/`--help`), and
    `("unknown", option, [])` for an option not known here. An option that takes a value
    takes it (`-X dev`, `--check-hash-based-pycs always`: never read as the script, rev2
    H3); `python x.py -m json` runs x.py."""
    k = 0
    while k < len(rest):
        a = rest[k]
        if a == "-":
            return "code", "", []
        if a == "--":
            return ("script", rest[k + 1], rest[k + 2:]) if k + 1 < len(rest) \
                else ("none", "", [])
        if not a.startswith("-"):
            return "script", a, rest[k + 1:]
        if a.startswith("--"):
            name, eq, _ = a[2:].partition("=")
            if name in _PYTHON_LONG_VALUED:
                if not eq:
                    k += 1                    # its value is the next word
            elif name not in _PYTHON_LONG_FLAGS or eq:
                return "unknown", a, []
            k += 1
            continue
        cluster = a[1:]
        for j, flag in enumerate(cluster):
            tail = cluster[j + 1:]
            if flag == "m":
                if tail:
                    return "module", tail, rest[k + 1:]
                if k + 1 < len(rest):
                    return "module", rest[k + 1], rest[k + 2:]
                return "unknown", a, []
            if flag in "ci":
                # `-i` reads more code from stdin once the script ends (`... | python -i x.py`)
                return "code", "", []
            if flag in "WX":
                value = tail
                if not tail:
                    k += 1                    # its value is the next word
                    value = rest[k] if k < len(rest) else ""
                if flag == "X" and value.split("=", 1)[0] not in _PYTHON_X_OPTIONS:
                    return "unknown", f"-X {value}", []
                if flag == "W" and "." in "".join(value.split(":")[2:3]):
                    # A WARNING CATEGORY `module.Class` IMPORTS that module at startup
                    return "unknown", f"-W {value}", []
                break
            if flag not in _PYTHON_FLAGS:
                return "unknown", a, []
        k += 1
    return "none", "", []


def _python_workspace_module(name: str, rest: list[str], cwd: str | None) -> bool:
    """Whether `python -m <name>` runs THE WORKSPACE'S OWN MODULE: the directory it runs in is
    first on the module path (not with `-I`/`-P`, which leave it off), and holds `<top>.py` or
    the regular package `<top>/__init__.py`, spelt exactly (a namespace directory yields to an
    installed package of the same name). Anything else is an installed package's tool (rev2
    K3). The native reader's `python_workspace_module` is the same."""
    if not cwd:
        return False
    k = 0
    while k < len(rest):                     # the interpreter's options, as _python_invocation
        a = rest[k]
        if a in ("-", "--") or not a.startswith("-"):
            break
        if a.startswith("--"):
            if a == "--check-hash-based-pycs":
                k += 1                        # its value is the next word
            k += 1
            continue
        cluster, module = a[1:], False
        for j, flag in enumerate(cluster):
            if flag in "IP":
                return False                  # the directory is left off the module path
            if flag in "WX":
                if not cluster[j + 1:]:
                    k += 1                    # its value is the next word
                break
            if flag in "mc":
                module = True
                break
        if module:
            break
        k += 1
    top = name.split(".")[0]
    if not top or top.startswith(".") or "/" in top or "\\" in top:
        return False
    try:
        if f"{top}.py" in os.listdir(cwd):
            return os.path.isfile(os.path.join(cwd, f"{top}.py"))
        return top in os.listdir(cwd) and "__init__.py" in os.listdir(os.path.join(cwd, top)) \
            and os.path.isfile(os.path.join(cwd, top, "__init__.py"))
    except OSError:
        return False


def _python_compile_operands(mod: str, args: list[str]) -> tuple[list[str], int]:
    """The places `python -m compileall|py_compile` writes compiled files beside (its operands)
    and how many it writes that cannot be read: none given (compileall: every directory on
    the module path; py_compile: names read from stdin), `-i` (a list read from a file), an
    option not known here."""
    valued, flags = ("rdspxoej", "lfqb") if mod == "compileall" else ("", "q")
    places, unknown, k = [], 0, 0
    while k < len(args):
        a = args[k]
        if a == "--":
            places += args[k + 1:]
            break
        if a == "-" or not a.startswith("-"):
            if a == "-":
                unknown += 1
            else:
                places.append(a)
        elif a.startswith("--"):
            name, eq, _ = a[2:].partition("=")
            if mod == "compileall" and _long_matches(name, ("invalidation-mode",)) \
                    and not _long_matches(name, ("hardlink-dupes",)):
                if not eq:
                    k += 1
            elif not (mod == "compileall" and _long_matches(name, ("hardlink-dupes",))
                      and not eq):
                unknown += 1
        else:
            for j, flag in enumerate(a[1:]):
                if flag in valued:
                    if not a[j + 2:]:
                        k += 1                # its value is the next word
                    break
                if flag not in flags:
                    unknown += 1              # `-i list`, or an option not known here
                    break
        k += 1
    if not places:
        unknown += 1
    return places, unknown


#: THE STANDARD LIBRARY'S TOP-LEVEL MODULES (`sys.stdlib_module_names` of CPython 3.12, with
#: those removed in 3.12-3.13 and the packages it leaves out, lower case). `python -m <one of
#: these>` runs a tool whose behaviour is known: it is read only where it is proven not to
#: write elsewhere (`_PYTHON_MODULE_*` below), and asked for otherwise -- `zipfile -e a.zip ..`,
#: `pickletools -o ../y`, `cProfile -o`, `trace -C`, `timeit` (inline code) (rev2 H4). Any
#: other module is the workspace's own or an installed package's code, run as a script is.
#: The native reader holds the same list (`PYTHON_STDLIB`).
_PYTHON_STDLIB = frozenset(
    "__future__ _abc _aix_support _ast _asyncio _bisect _blake2 _bootsubprocess _bz2 _codecs "
    "_codecs_cn _codecs_hk _codecs_iso2022 _codecs_jp _codecs_kr _codecs_tw _collections "
    "_collections_abc _compat_pickle _compression _contextvars _crypt _csv _ctypes _curses "
    "_curses_panel _datetime _dbm _decimal _dummy_thread _elementtree _frozen_importlib "
    "_frozen_importlib_external _functools _gdbm _hashlib _heapq _imp _io _json _locale "
    "_lsprof _lzma _markupbase _md5 _msi _multibytecodec _multiprocessing _opcode _operator "
    "_osx_support _overlapped _pickle _posixshmem _posixsubprocess _py_abc _pydatetime "
    "_pydecimal _pyio _pylong _pyrepl _queue _random _scproxy _sha1 _sha2 _sha3 _signal "
    "_sitebuiltins _socket _sqlite3 _sre _ssl _stat _statistics _string _strptime _struct "
    "_symtable _thread _threading_local _tkinter _tokenize _tracemalloc _typing _uuid "
    "_warnings _weakref _weakrefset _winapi _wmi _zoneinfo abc aifc antigravity argparse "
    "array ast asynchat asyncio asyncore atexit audioop base64 bdb binascii binhex bisect "
    "builtins bz2 cprofile calendar cgi cgitb chunk cmath cmd code codecs codeop collections "
    "colorsys compileall concurrent configparser contextlib contextvars copy copyreg crypt "
    "csv ctypes curses dataclasses datetime dbm decimal difflib dis distutils doctest "
    "dummy_threading email encodings ensurepip enum errno faulthandler fcntl filecmp "
    "fileinput fnmatch formatter fractions ftplib functools gc genericpath getopt getpass "
    "gettext glob graphlib grp gzip hashlib heapq hmac html http idlelib imaplib imghdr imp "
    "importlib inspect io ipaddress itertools json keyword lib2to3 linecache locale logging "
    "lzma macpath mailbox mailcap marshal math mimetypes mmap modulefinder msilib msvcrt "
    "multiprocessing netrc nis nntplib nt ntpath nturl2path numbers opcode operator optparse "
    "os ossaudiodev parser pathlib pdb pickle pickletools pipes pkgutil platform plistlib "
    "poplib posix posixpath pprint profile pstats pty pwd py_compile pyclbr pydoc pydoc_data "
    "pyexpat queue quopri random re readline reprlib resource rlcompleter runpy sched "
    "secrets select selectors shelve shlex shutil signal site smtpd smtplib sndhdr socket "
    "socketserver spwd sqlite3 sre_compile sre_constants sre_parse ssl stat statistics "
    "string stringprep struct subprocess sunau symbol symtable sys sysconfig syslog tabnanny "
    "tarfile telnetlib tempfile termios test textwrap this threading time timeit tkinter "
    "token tokenize tomllib trace traceback tracemalloc tty turtle turtledemo types typing "
    "unicodedata unittest urllib uu uuid venv warnings wave weakref webbrowser winreg "
    "winsound wsgiref xdrlib xml xmlrpc xxsubtype zipapp zipfile zipimport zlib "
    "zoneinfo".split())


def _awk_program_safe(rest: list[str]) -> bool:
    """An awk command line whose programs only compute and print (`_awk_text_safe`); a
    program file (`-f`), an include or a loaded extension is not read."""
    programs, explicit, i = [], False, 0
    while i < len(rest):
        a = rest[i]
        if a == "--":
            if not explicit and not programs and i + 1 < len(rest):
                programs.append(rest[i + 1])
            break
        if a.startswith("--"):
            name, eq, value = a[2:].partition("=")
            if name == "source":
                explicit = True
                if eq:
                    programs.append(value)
                elif i + 1 < len(rest):
                    i += 1
                    programs.append(rest[i])
                else:
                    return False
            elif name in ("assign", "field-separator"):
                if not eq:
                    i += 1
            else:
                return False
        elif len(a) > 1 and a.startswith("-"):
            if a[1] in "Fv":
                if len(a) == 2:
                    i += 1
            elif a[1] == "e":
                explicit = True
                if len(a) == 2:
                    i += 1
                    if i >= len(rest):
                        return False
                    programs.append(rest[i])
                else:
                    programs.append(a[2:])
            else:
                return False
        elif not explicit and not programs:
            programs.append(a)
        i += 1
    # each piece, and the pieces read as ONE program: an awk that joins `-e 'BEGIN {' -e 'print
    # 1 > "../y" }'` puts that `>` in an action (rev2 run 15)
    return all(_awk_text_safe(x) for x in programs) \
        and _awk_text_safe("\n".join(programs))


def _awk_text_safe(program: str) -> bool:
    """An awk program that neither runs a command (`system`, `|`), reads one (`getline`)
    nor redirects output. A `>` is a comparison only where awk cannot read it as a redirect:
    `>=`, in a pattern (before any `{`), or inside parentheses that hold a plain expression.
    In an action `print 1 > 0 "/../x"` WRITES the file `0/../x` (rev2 G5): what follows a
    `>` there is a concatenation, never proved a number."""
    text = program.replace("||", "")
    # `@include`/`@load` bring in code not read here; `@f(...)` calls a function by name
    if "system" in text or "getline" in text or "|" in text or "@" in text:
        return False
    first = text.find("{")
    for k, c in enumerate(text):
        if c != ">":
            continue
        after = text[k + 1:k + 2]
        if after == "=":
            continue
        if after == ">":
            return False                      # `>>` appends
        if first < 0 or k < first:
            continue                          # a pattern: no output there to redirect
        if not _awk_parenthesised(text, k):
            return False
    return True


def _awk_parenthesised(text: str, k: int) -> bool:
    """Whether the character at `k` lies in parentheses whose text is a plain expression: no
    string, regex, block, statement end, comment or escape in it, so neither parenthesis can be
    text inside a string or a regex (`/[(]/ ... /[)]/` puts a `/` in between)."""
    depth, opened = 0, -1
    for j in range(k - 1, -1, -1):
        if text[j] == ")":
            depth += 1
        elif text[j] == "(":
            if depth == 0:
                opened = j
                break
            depth -= 1
    if opened < 0:
        return False
    depth, closed = 0, -1
    for j in range(k + 1, len(text)):
        if text[j] == "(":
            depth += 1
        elif text[j] == ")":
            if depth == 0:
                closed = j
                break
            depth -= 1
    if closed < 0:
        return False
    return not any(c in text[opened + 1:closed] for c in "/{};\n\"'#\\")


def _sed_reading(rest: list[str]):
    """A sed command line as (scripts, files, in place); None for a script read from a
    file (`-f`)."""
    scripts, positional, explicit, in_place, i = [], [], False, False, 0
    suffix = ""
    while i < len(rest):
        a = rest[i]
        if a == "--":
            positional += rest[i + 1:]
            break
        if a.startswith("--"):
            name, eq, value = a[2:].partition("=")
            if _long_matches(name, ("file",)):
                return None
            if _long_matches(name, ("expression",)):
                explicit = True
                if eq:
                    scripts.append(value)
                else:
                    i += 1
                    if i >= len(rest):
                        return None
                    scripts.append(rest[i])
            elif _long_matches(name, ("in-place",)):
                in_place = True
                suffix = value
            elif _long_matches(name, ("line-length",)) and not eq:
                i += 1
        elif len(a) > 1 and a.startswith("-"):
            cluster = a[1:]
            for k, flag in enumerate(cluster):
                tail = cluster[k + 1:]
                if flag == "e":
                    explicit = True
                    if tail:
                        scripts.append(tail)
                    else:
                        i += 1
                        if i >= len(rest):
                            return None
                        scripts.append(rest[i])
                    break
                if flag == "f":
                    return None
                if flag == "i":
                    in_place = True
                    suffix = tail
                    break
                if flag == "l":
                    if not tail:
                        i += 1
                    break
        else:
            positional.append(a)
        i += 1
    if not explicit and positional:
        scripts.append(positional.pop(0))
    if in_place and ("/" in suffix or "\\" in suffix):
        # A BACKUP SUFFIX WITH A `/` names the backup's directory too (`-i'../*'` writes
        # `../README.md`): where it lands is not read here (rev2 G2)
        return None
    return scripts, positional, in_place


def _sed_delimited(text: str, i: int, parts: int) -> int | None:
    """The index after `parts` fields that follow the delimiter at `i`."""
    if i >= len(text) or text[i] == "\\" or text[i].isspace():
        return None
    delimiter = text[i]
    i += 1
    for _ in range(parts):
        while True:
            if i >= len(text):
                return None
            c = text[i]
            i += 1
            if c == "\\":
                i += 1
            elif c == delimiter:
                break
    return i


def _sed_address(text: str, i: int) -> int | None:
    """The index after an address at `i`, or None when there is none there."""
    if i < len(text) and text[i].isdigit():
        while i < len(text) and text[i].isdigit():
            i += 1
        if i < len(text) and text[i] == "~":
            i += 1
            while i < len(text) and text[i].isdigit():
                i += 1
        return i
    if i < len(text) and text[i] == "$":
        return i + 1
    if i < len(text) and text[i] == "/":
        j = _sed_delimited(text, i, 1)
        if j is None:
            return None
        while j < len(text) and text[j] in "IM":
            j += 1
        return j
    if i < len(text) and text[i] == "\\":
        return _sed_delimited(text, i + 1, 1)
    return None


def _sed_script_safe(script: str) -> bool:
    """A sed script of commands that only print, delete, substitute or transliterate,
    with plain addresses: no `w`/`W` (writes a file), `e` (runs a command), `r`/`R` (reads
    a file), `s` flags `w` or `e`, labels, blocks or text commands."""
    i, n = 0, len(script)

    def blank(k: int) -> int:
        while k < n and script[k].isspace() and script[k] != "\n":
            k += 1
        return k

    while True:
        while i < n and (script[i].isspace() or script[i] == ";"):
            i += 1
        if i >= n:
            return True
        j = _sed_address(script, i)
        if j is not None:
            i = blank(j)
            if i < n and script[i] == ",":
                j = _sed_address(script, blank(i + 1))
                if j is None:
                    return False
                i = j
        i = blank(i)
        if i < n and script[i] == "!":
            i = blank(i + 1)
        if i >= n:
            return False
        command = script[i]
        i += 1
        if command in "pdDnNPgGhHx=z":
            pass
        elif command in "qQl":
            i = blank(i)
            while i < n and script[i].isdigit():
                i += 1
        elif command == "s":
            j = _sed_delimited(script, i, 2)
            if j is None:
                return False
            i = j
            while i < n and script[i] in "gpiImM0123456789":
                i += 1
        elif command == "y":
            j = _sed_delimited(script, i, 2)
            if j is None:
                return False
            i = j
        else:
            return False
        i = blank(i)
        if i < n and script[i] not in ";\n":
            return False


#: Words of a condition, loop or definition: a command holding one is not straight-line,
#: so a directory change in it may not have been made.
_CONTROL = {"if", "then", "else", "elif", "elseif", "fi", "case", "esac", "switch", "while",
            "until", "for", "foreach", "foreach-object", "%", "do", "done", "select",
            "function", "try", "catch", "finally", "trap"}
#: Words that begin a loop: a relative directory change inside one is not followed.
_LOOPS = {"for", "while", "until", "select", "foreach", "foreach-object", "%", "do"}
_CHANGES_DIRECTORY = {"cd", "pushd", "set-location", "sl", "push-location", "chdir",
                      "popd", "pop-location"}


def _linked_statements(toks: list[str]) -> list[tuple[list[str], str | None, str | None, bool, int]]:
    """`statements`, each with what joins it before and after (a separator, None at an
    end), whether `!` negates it, and how many groups (`(`, `{`) it is inside."""
    out, cur, before, negated, groups = [], [], None, False, 0
    for t in toks:
        if t == "&" and not cur and before == "|":
            # PowerShell's call operator (`a | & Copy-Item x`, rev2 H2) and Bash's `|&` both
            # leave the next command at the receiving end of the pipe
            continue
        if t in _SEPARATORS:
            if cur:
                out.append((cur, before, t, negated, groups))
            if t in ("(", "{"):
                groups += 1
            elif t in (")", "}"):
                groups = max(0, groups - 1)
            cur, negated, before = [], False, t
            continue
        if not cur and _keyword(t):
            negated = negated or t == "!"
            continue
        cur.append(t)
    if cur:
        out.append((cur, before, None, negated, groups))
    return [s for s in out
            if not (len(s[0]) >= 2 and s[0][1] == "in" and re.match(r"^\$?\w+$", s[0][0]))]


def _directory_change(words: list[str], here: list[str | None],
                      looping: bool) -> list[str | None] | None:
    """THE DIRECTORIES A STATEMENT LEAVES ITS SHELL IN, when it changes directory: one per
    directory it may have started in, None where that cannot be known (a variable, `cd`
    alone, `cd -`, `popd`, an assignment such as `CDPATH=` in front, a relative change
    inside a loop). None when it does not change directory."""
    assigned = bool(words) and bool(re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", words[0]))
    args = list(words)
    while args and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", args[0]):
        args.pop(0)
    if not _READING_POWERSHELL.get():
        # `cd \-P ..`, `cd "--" ..`, `\cd ..` as Bash passes them (rev2 run 21, M1); PowerShell's
        # `Set-Location` binds a quoted `"-Path"` as its argument, so its words stay as written
        args = [as_passed(a) for a in args]
    # A CHANGE BEHIND WHAT RUNS IT IN THIS SHELL is still made: `command [-p] cd ..`,
    # `builtin cd ..`, PowerShell's `$x = Set-Location ..`.
    while True:
        if not args:
            return None
        head = os.path.basename(args[0].strip("'\"").replace("\\", "/")).lower()
        if head in ("command", "builtin"):
            args = args[1:]
            while args and args[0] in ("-p", "-P", "--"):
                args = args[1:]
            continue
        if _READING_POWERSHELL.get() and args[1:2] == ["="] and _ps_value(args[0]):
            args = args[2:]
            continue
        break
    prog = os.path.basename(args[0].strip("'\"").replace("\\", "/")).lower()
    if prog.endswith(".exe"):
        prog = prog[:-4]
    if prog not in _CHANGES_DIRECTORY:
        return None
    if assigned or prog in ("popd", "pop-location"):
        return [None]
    powershell = _READING_POWERSHELL.get()
    target, i = None, 1
    while i < len(args):
        a = args[i]
        if a in (">", ">>", "2>", "<"):
            i += 2
            continue
        if a == "2>&1":
            i += 1
            continue
        if a == "-":
            return [None]
        if len(a) > 1 and a.startswith("-"):
            if powershell:
                name, colon, attached = a[1:].partition(":")
                if name and any(p.startswith(name.lower())
                                for p in ("path", "literalpath", "lp", "pspath")):
                    target = attached if colon else (args[i + 1] if i + 1 < len(args) else None)
                    break
                # ANY OTHER PARAMETER may take a value (`-StackName s ..` goes to `..`, not `s`:
                # rev2 G6): only the switch `-PassThru` is known
                if not (name and "passthru".startswith(name.lower()) and not colon):
                    return [None]
            elif not re.match(r"^(?:-[LPe@n]+|--)$", a):
                return [None]                 # not one of cd's or pushd's own options
            i += 1
            continue
        target = a
        break
    if target is None:
        return [None]
    word = shell_word(target.strip(), powershell) or ""
    if re.match(r"^[+-]\d+$", word):
        return [None]                         # a place on the directory stack
    if looping and not (word.startswith("~") or os.path.isabs(_msys(word))):
        return [None]
    out: list[str | None] = []
    for place in here:
        r = resolve(target, place)
        if r not in out:
            out.append(r)
    return out


def _merge_parts(intended: _Part, others: list[_Part]) -> _Part:
    """One statement read where the command means to be (`intended`, which decides what
    it is, reads and where it runs) and in every other directory it may be in: those add
    their writes and the places they run in. A read elsewhere adds nothing: reads are
    not bounded by the workspaces."""
    rank = ["other", "delete", "network", "install", "git-remote", "edit", "git",
            "run", "build", "test", RESEARCH, "read"]
    others = [p for p in others if p.category != "read"]
    if not others:
        return intended
    weight = lambda p: rank.index(p.category) if p.category in rank else 0
    heaviest = min([intended, *others], key=weight)
    merged = _Part(heaviest.category, intended.program, list(intended.writes),
                   intended.unknown_writes, list(intended.reads), intended.runs_in,
                   intended.why or heaviest.why, intended.reads_unplaced)
    merged.code = list(intended.code)
    merged.reserved = intended.reserved or next((p.reserved for p in others if p.reserved), None)
    for p in others:
        merged.code += [c for c in p.code if c not in merged.code]
        merged.writes += [w for w in p.writes if w not in merged.writes]
        merged.unknown_writes += p.unknown_writes
        if p.category in ("test", "build", "run", "git", "other") or p.program == "git":
            merged.more_runs_in.append(p.runs_in)
    return merged


#: BATCH E (demoE E-17, 2026-12-05): PROGRAMS THAT MAKE EXECUTION OUTLIVE THE RUN, or manage
#: what does: a scheduled task, cron or `at` job, service, systemd or launchd unit, detached
#: session, background job or process started apart from the command. A governed run escaped
#: its containment through one; no task's consent covers it, in any shell.
RESERVED_OUTLIVING = frozenset({
    "schtasks", "at", "batch", "crontab", "systemd-run", "systemctl", "service", "launchctl",
    "nohup", "setsid", "disown", "daemonize", "start-stop-daemon", "tmux", "screen",
    "start", "start-process", "saps", "sc", "wmic", "reg",
    "register-scheduledtask", "set-scheduledtask", "start-scheduledtask",
    "enable-scheduledtask", "register-scheduledjob", "set-scheduledjob", "add-jobtrigger",
    "new-jobtrigger", "start-job", "sajb", "start-threadjob",
    "new-service", "set-service", "start-service", "sasv", "restart-service",
    "invoke-cimmethod", "invoke-wmimethod",
})
#: A statement run in the background (`cmd &`) keeps running after the command ends.
RESERVED_BACKGROUND = ("it starts a program in the background that keeps running after the "
                       "command ends (`&`)")
#: BATCH E (demoE E-13): words that name a deploy, release or publication, in a script's or
#: target's name or the subcommand given to a script
RESERVED_DEPLOY_WORDS = frozenset({"deploy", "redeploy", "undeploy", "release", "publish",
                                   "promote", "rollback", "rollout"})
#: What Mentis's own release tool does without changing an environment
RESERVED_ENV_READS = frozenset({"status", "releases", "verify", "lifecycle", "build",
                                "build-binaries", "attest-binary"})
#: BATCH E (demoE E-18): branches shared by convention, which a push from a task never updates
RESERVED_BRANCHES = frozenset({"main", "master", "trunk", "develop", "development", "dev",
                               "prod", "production", "stable", "staging", "live", "gh-pages"})
RESERVED_BRANCH_PREFIXES = ("release/", "releases/", "release-", "integrate/")
#: What the owner is told, after the reason, for every reserved statement
RESERVED_SUFFIX = "no task's consent covers this, so the owner decides it each time"


def _deploy_word(word: str) -> bool:
    base = os.path.basename(word.strip("'\"").replace("\\", "/")).lower()
    return any(piece in RESERVED_DEPLOY_WORDS or piece.startswith("deploy")
               for piece in re.split(r"[^a-z0-9]+", base))


def _reserved_branch(name: str) -> bool:
    low = name.lower()
    if low.startswith("refs/heads/"):
        low = low[len("refs/heads/"):]
    return low in RESERVED_BRANCHES or low.startswith(RESERVED_BRANCH_PREFIXES) \
        or "integration" in low


def _push_reserved(args: list[str]) -> str | None:
    """WHY A `git push` IS THE OWNER'S: it forces, deletes, mirrors or pushes every branch, or
    updates a shared branch (`RESERVED_BRANCHES`), or a branch it does not name (`git push`,
    `git push origin HEAD`: the current branch may be one). A long option by any prefix."""
    positional: list[str] = []
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--":
            positional += args[i + 1:]
            break
        if a.startswith("--"):
            name, eq, _ = a[2:].partition("=")
            if _long_matches(name, ("force", "force-with-lease", "force-if-includes", "delete",
                                    "mirror", "all", "branches", "prune", "tags")):
                return f"it force-pushes, deletes or replaces remote branches (`{a}`)"
            i += 2 if not eq and _long_matches(name, ("push-option", "repo", "receive-pack",
                                                      "exec")) else 1
            continue
        if a.startswith("-") and len(a) > 1:
            if _short_flag(a, "fd"):
                return f"it force-pushes, deletes or replaces remote branches (`{a}`)"
            i += 2 if a == "-o" else 1
            continue
        positional.append(a)
        i += 1
    if len(positional) < 2:
        return "it pushes a branch it does not name (`git push`)"
    for spec in positional[1:]:
        if spec.startswith("+"):
            return f"it force-pushes, deletes or replaces remote branches (`{spec}`)"
        src, colon, dst = spec.partition(":")
        if colon and not src:
            return f"it force-pushes, deletes or replaces remote branches (`{spec}`)"
        target = dst if colon else src
        if not target or "*" in spec \
                or re.match(r"^(?:HEAD(?:$|[~^@])|@)", target, re.IGNORECASE):
            return f"it pushes a branch it does not name (`{spec}`)"
        if _reserved_branch(target):
            return f"it pushes to a shared branch (`{target}`)"
    return None


#: rev2 run 61 (F3): RUNNERS THAT RUN ANY COMMAND they are given, after these words (none: the
#: runner itself). What they run is reserved as that command is, whatever the runner's own
#: category (`install`) the task grants. (`npx`, `npm exec`, `pnpm dlx`, `yarn dlx`, `bun x` run
#: only a tester or builder inside a task; `cargo run` runs the workspace's own binary.)
RUNNERS: dict[str, tuple[tuple[str, ...], ...]] = {
    "uv": (("run",), ("tool", "run")), "uvx": ((),),
    "poetry": (("run",),), "pipenv": (("run",),), "pdm": (("run",),), "rye": (("run",),),
    "hatch": (("run",),), "pipx": (("run",),),
    "conda": (("run",),), "mamba": (("run",),), "micromamba": (("run",),),
}


def _runner_inner(prog: str, rest: list[str]) -> tuple[str, list[str] | str] | None:
    """WHAT A RUNNER (`RUNNERS`) RUNS: `("inner", words)` (the command it runs), `("unread",
    why)` when the runner's own options come before it (`uv run --with x git push`, `uv --quiet
    run ...`, `conda run -n x ...`: whether a word is an option's value is not read), None for
    anything else. Both readers read the same (the native `runner_inner`)."""
    forms = RUNNERS.get(prog)
    if forms is None:
        return None
    low = [a.lower() for a in rest]
    after: list[str] | None = None
    for form in forms:
        if tuple(low[:len(form)]) == form:
            after = rest[len(form):]
            break
    if after is None:
        if low[:1] and low[0].startswith("-") and "run" in low:
            return "unread", f"what `{prog} ... run` runs behind its own options is not read"
        return None
    if after[:1] == ["--"]:
        after = after[1:]
    if not after:
        return None
    if after[0].startswith("-"):
        return "unread", (f"what `{prog}` runs behind its own options (`{after[0]}`) is not "
                          f"read")
    return "inner", after


#: rev2 H2: THE PACKAGE MANAGERS' EXACT INSTALL FORMS. A package manager is read as `install`
#: only when its leading words are one of these (no option before them, nothing it runs after
#: them), as `read` for a listing, and as nothing otherwise (asked). `()` = any arguments.
#: Both readers read the same (the native `INSTALL_FORMS`).
INSTALL_FORMS: dict[str, tuple[tuple[str, ...], ...]] = {
    "pip": (("install",), ("uninstall",)), "pip3": (("install",), ("uninstall",)),
    "uv": (("sync",), ("add",), ("remove",), ("lock",),
           ("pip", "install"), ("pip", "uninstall"), ("pip", "sync")),
    "poetry": (("install",), ("add",), ("remove",), ("lock",), ("sync",), ("update",)),
    "pipx": (("install",), ("uninstall",), ("upgrade",)),
    "conda": (("install",), ("remove",), ("update",)),
    "choco": (("install",), ("uninstall",), ("upgrade",)),
    "winget": (("install",), ("uninstall",), ("upgrade",)),
    "scoop": (("install",), ("uninstall",), ("update",)),
    "apt": (("install",), ("remove",), ("update",), ("upgrade",)),
    "apt-get": (("install",), ("remove",), ("update",), ("upgrade",)),
    "brew": (("install",), ("uninstall",), ("upgrade",), ("update",)),
    "cargo-install": ((),),
    "ensurepip": ((),),
}
#: what a package manager lists (`pip list`): a read
INSTALL_READS = ("list", "show", "freeze", "--version")
#: ensurepip's own options: it installs pip into the running interpreter and nothing else
ENSUREPIP_OPTIONS = ("--upgrade", "--default-pip", "--user", "--altinstall",
                     "-v", "--verbose")
#: rev2 H1/H2: A PACKAGE TOOL THAT RUNS AS A MODULE (`python -m uv`, `python -m pip`): read as
#: its executable form.
PACKAGE_MODULES = frozenset({*RUNNERS, "pip", "ensurepip"})


def _install_form(prog: str, rest: list[str]) -> str | None:
    """A PACKAGE MANAGER'S READING (`INSTALL_FORMS`): `"install"` for an exact install form,
    `"read"` for a listing, None for anything else (not read). Both readers read the same (the
    native `install_form`)."""
    low = [a.strip("'\"").lower() for a in rest]
    if prog == "ensurepip":
        return "install" if all(a in ENSUREPIP_OPTIONS for a in low) else None
    if low[:1] and low[0] in INSTALL_READS:
        return "read"
    for form in INSTALL_FORMS.get(prog, ()):
        if form and tuple(low[:len(form)]) == form:
            return "install"
        if not form:
            return "install"
    return None


def _leading_words(words: list[str]) -> list[str]:
    """A SCRIPT'S SUBCOMMAND, and each word before it that may be an option's value: `ship.py
    --env prod deploy` deploys (rev2 run 61, the class of F2). A word straight after an option
    written without `=` may be its value, so the next word is read too; the first word that
    cannot be a value ends it. Both readers read the same (the native `leading_words`)."""
    out: list[str] = []
    valued = False
    for a in words:
        if a.startswith("-") and a != "-":
            valued = a != "--" and "=" not in a
            continue
        out.append(a)
        if not valued:
            break
        valued = False
    return out


def _env_tool_reserved(after: list[str]) -> str | None:
    """MENTIS'S OWN RELEASE TOOL (`tools/env/mentis_env.py`) is read by what it does, as its
    argparse parser reads `after` (its words): its help and its reads (`RESERVED_ENV_READS`)
    stay the task's; any other subcommand changes an environment. Before the subcommand the
    tool takes only `--config VALUE` / `--config=VALUE` (any prefix of `--config`) and its help;
    any other word there is not read and is the owner's (rev2 run 61, F2: `--config status
    deploy` deploys). `-h`/`--help` is help only before `--` (after it, a positional: N2)."""
    k = 0
    while k < len(after):
        a = after[k]
        if a == "--" or not a.startswith("-"):
            break
        name, eq, _ = a[2:].partition("=") if a.startswith("--") else ("", "", "")
        if a == "-h" or (name and not eq and "help".startswith(name)):
            return None
        if name and "config".startswith(name):
            if eq:
                k += 1
                continue
            if k + 1 < len(after) and not after[k + 1].startswith("-"):
                k += 2
                continue
        return f"it runs Mentis's release tool with an option not read here (`{a}`)"
    if k < len(after) and after[k] == "--":
        return "it runs Mentis's release tool with an option not read here (`--`)"
    if k >= len(after):
        return None                                  # no subcommand: argparse refuses it
    sub, words = after[k], after[k + 1:]
    if "--" in words:
        words = words[:words.index("--")]
    if sub.lower() in RESERVED_ENV_READS or any(a in ("-h", "--help") for a in words):
        return None
    return (f"it changes a Mentis environment with its release tool (`{sub}`): a deploy goes "
            f"through initiate_release")


def _reserved(prog: str, rest: list[str]) -> str | None:
    """BATCH E (demoE E-17, E-13, E-18; permsec 2026-12-05): WHY NO TASK'S CONSENT COVERS
    this statement, read from its program (`prog`, lower case, no `.exe`) and its words as
    the program receives them: execution that outlives the run, a deploy or publication of
    an environment, a push to a shared branch or one not named, a merge or release on the
    remote. The native `reserved` reads the same."""
    if prog in RESERVED_OUTLIVING:
        return f"it schedules or starts execution that outlives this run (`{prog}`)"
    positional = [a for a in rest if not a.startswith("-")]
    if prog == "git":
        i = 0
        while i < len(rest) and rest[i].startswith("-"):
            i += 2 if rest[i] in ("-C", "-c", "--git-dir", "--work-tree", "--namespace") else 1
        sub = rest[i].lower() if i < len(rest) else ""
        after = rest[i + 1:]
        if sub == "push":
            return _push_reserved(after)
        if sub == "maintenance" and after[:1] and after[0].lower() in ("start", "register"):
            return "it schedules or starts execution that outlives this run (`git maintenance`)"
        return None
    if prog == "gh":
        low = [a.lower() for a in positional]
        pairs = list(zip(low, low[1:]))
        if ("pr", "merge") in pairs:
            return "it merges a pull request into a shared branch on the remote (`gh pr merge`)"
        if any(a == "release" and b in ("create", "delete", "edit", "upload", "delete-asset")
               for a, b in pairs):
            return "it publishes or changes a release on the remote (`gh release`)"
        if low[:1] == ["api"]:
            method, _ = _option_values(rest, "X", ("method",))
            if any(m.upper() != "GET" for m in method) or _long_given(
                    rest, "field", "raw-field", "input") \
                    or any(_short_flag(a, "fF") for a in rest):
                return "it changes something on the remote through its API (`gh api`)"
        return None
    if not prog.startswith(("$", "(")) and _deploy_word(prog):
        return f"it deploys, releases or publishes (`{prog}`)"
    if prog == "mentis_env.py":
        # the release tool run by its path (a file association runs it in PowerShell and cmd)
        return _env_tool_reserved(rest)
    if prog in PYTHONS:
        kind, script, after = _python_invocation(rest)
        if kind == "module" and script.lower().rsplit(".", 1)[-1] == "mentis_env":
            return _env_tool_reserved(after)
        if kind != "script":
            return None
        if os.path.basename(script.replace("\\", "/")).lower() == "mentis_env.py":
            return _env_tool_reserved(after)
        named = [script] + _leading_words(after)
    elif prog in NODES:
        named = positional[:2]
    elif prog in PACKAGERS:
        named = positional[1:2] if positional[:1] and positional[0].lower() in (
            "run", "run-script") else positional[:1]
    elif prog in ("make", "gmake", "just"):
        named = [a for a in positional if "=" not in a]
    else:
        return None
    word = next((w for w in named if _deploy_word(w)), None)
    if word is not None:
        return f"it deploys, releases or publishes (`{word}`)"
    return None


def _simple(words: list[str], cwd: str | None,
            powershell: bool = False) -> tuple[_Part, str | None]:
    """One simple command: what it is, and the cwd after it (for `cd`).
    A reader whose output is redirected into a file is a write."""
    searches = _SECRET_SEARCHES.get()
    if searches is not None:
        # A RECURSIVE SEARCH OF A DIRECTORY HOLDING SECRETS reads them though it names only
        # the directory (round 2, `secret_search`): the program itself, behind any setting in
        # front (`LANG=C grep -r ...`) or the PowerShell call operator, is the one searched.
        from mentis.secret_search import search as _search
        lead = list(words)
        while lead and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", lead[0]):
            lead.pop(0)
        if lead[:1] == ["&"]:
            lead = lead[1:]
        elif lead and lead[0].startswith("&") and len(lead[0]) > 1:
            lead = [lead[0][1:]] + lead[1:]
        searched = _search(lead, cwd)
        if searched is not None:
            searches.append(searched)
    found: list[str] = []
    reserving = _RESERVED.set(found)
    try:
        p, after = _simple_unredirected(words, cwd, powershell)
    finally:
        _RESERVED.reset(reserving)
    if found and not p.reserved:
        p.reserved = found[0]
    if p.reserved and p.category == "read":
        # WHAT IS RESERVED IS NOT A READ, which every mode grants
        p.category = "run"
    if p.category == "read" and (p.writes or p.unknown_writes):
        p.category = "edit"
    # WHAT MENTIS CANNOT CLASSIFY RUNS WHERE IT IS RUN, and is checked there.
    if p.category in ("other", "run", "test", "build") and p.runs_in is None:
        p.runs_in = cwd
    return p, after


def _simple_unredirected(words: list[str], cwd: str | None,
                         powershell: bool = False) -> tuple[_Part, str | None]:
    # redirections first: `> f`, `>> f`, `2> f`, `2>&1`, `< f`
    args, writes, unknown, reads = [], [], 0, []
    i = 0
    while i < len(words):
        w = words[i]
        if w in (">", ">>", "2>"):
            target = words[i + 1] if i + 1 < len(words) else ""
            i += 2
            if target.lower() in _NEUTRAL_REDIRECT or target.startswith("&"):
                continue
            r = resolve(target, cwd)
            if r is None:
                unknown += 1
            else:
                writes.append(r)
            continue
        if w == "2>&1":
            i += 1
            continue
        if w == "<" and i + 1 < len(words) and words[i + 1] == ">":
            # `<> f` opens f for reading and writing, creating it
            r = resolve(words[i + 2], cwd) if i + 2 < len(words) else None
            if r is None:
                unknown += 1
            else:
                writes.append(r)
            i += 3
            continue
        if w == "<":
            r = resolve(words[i + 1], cwd) if i + 1 < len(words) else None
            if r:
                reads.append(r)
            i += 2
            continue
        args.append(w)
        i += 1
    # environment assignments in front (`FOO=1 cmd`); one that steers what it runs or
    # where it writes (`PATH=.`, `GIT_DIR=`, `CARGO_TARGET_DIR=`) is not read
    while args and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", args[0]):
        if _steering(args[0]):
            return _Part("other", args[0].split("=", 1)[0], writes, unknown, reads,
                         runs_in=cwd, why="an environment setting changes what it runs "
                                          "or where it writes"), cwd
        args.pop(0)
    if not args:
        return _Part("read", "", writes, unknown, reads), cwd
    # THE PROGRAM'S NAME, ITS OPTIONS AND SUBCOMMANDS AS IT RECEIVES THEM (rev2 run 21, M1):
    # `w\sl`, `node "-e"`, `cd \-P`, `git "worktree" "add"` are `wsl`, `-e`, `-P`, `worktree add`.
    # A PowerShell program name stays as written: a quoted or split name (`Set-Lo''cation`) is
    # not one the statement readers know (a directory change, a pipeline's receiver), so it is
    # not read as one here either, and asks.
    passed_powershell = _READING_POWERSHELL.get()
    if not passed_powershell:
        args = [as_passed(args[0])] + args[1:]
    prog_raw = args[0].strip("'\"")
    if prog_raw.startswith("&") and len(prog_raw) > 1:
        prog_raw = prog_raw[1:]
    called = prog_raw == "&" and len(args) > 1
    if called:                                           # PowerShell call operator
        args = args[1:]
        prog_raw = args[0].strip("'\"")
    prog = os.path.basename(prog_raw.replace("\\", "/")).lower()
    if prog.endswith(".exe"):
        prog = prog[:-4]
    elif prog.endswith(".cmd") and prog[:-4] in PACKAGERS:
        # Node's own Windows shims (`npm.cmd`, `npx.cmd`): what a sandbox that refuses
        # `npm.ps1` is told to call (round 2 E)
        prog = prog[:-4]
    rest = args[1:]
    if not passed_powershell or _ps_native(prog_raw):
        # In PowerShell only a NATIVE PROGRAM's words are unquoted (rev2 run 22, N1): a quoted
        # `"-Path:x"` given to a cmdlet, an alias (`sc`, `ac`), a function, a script or a name
        # not known is an ARGUMENT, bound so by PowerShell; and a value's words, `$x "=" ...`,
        # are not a command's
        rest = [as_passed(a, passed_powershell) for a in rest]
    paths = [a for a in rest if _looks_like_path(a)]
    reserved = _reserved(prog, rest)
    holder = _RESERVED.get()
    if reserved and holder is not None:
        holder.append(reserved)
    # BATCH E (demoE E-8): `export NAME=value ...` sets what a setting in front of a command
    # sets (`NAME=value cmd`), for the rest of the command: one that steers what runs or
    # where it writes is not read, as there; any other is routine.
    if prog == "export" and not passed_powershell and rest \
            and all(re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", a) for a in rest):
        if any(_steering(a) for a in rest):
            return _Part("other", "export", writes, unknown, reads, runs_in=cwd,
                         why="an environment setting changes what it runs or where it "
                             "writes"), cwd
        return _Part("read", "", writes, unknown, reads), cwd

    def part(cat, **kw):
        kw.setdefault("reads", list(reads))
        return _Part(cat, prog, list(writes), unknown, **kw)

    def tooled(p: _Part, tool: str | None = None,
               words: list[str] | None = None) -> tuple[_Part, str | None]:
        # T1 (run 20's enumeration): EVERY WORD of a tester's, builder's, package manager's,
        # cargo/go/dotnet line that names a place or code must be the workspace's, and so must
        # the program when it is named by a path (`../other/node_modules/.bin/jest`)
        if p.category not in ("test", "build"):
            return p, cwd
        why, places = _tool_words(tool or prog, rest if words is None else words, cwd,
                                  powershell)
        if why:
            return part("other", why=why), cwd
        if not _the_system_program(prog_raw):
            places = [prog_raw, *places]
        for word in places:
            spellings = [word] + ([word.replace("\\", "/")] if "\\" in word else [])
            for spelt in spellings:
                if "'" in spelt and not powershell:
                    return part("other", why=f"where `{word}` is is not known"), cwd
                r = resolve("'" + spelt.replace("'", "''") + "'", cwd)
                if r is None:
                    return part("other", why=f"where `{word}` is is not known"), cwd
                if r not in p.code:
                    p.code.append(r)
        return p, cwd

    def carried(inner: tuple[_Part, str | None]) -> tuple[_Part, str | None]:
        # A COMMAND READ AS THE ONE IT RUNS (`env`, `uv run`, `$x = ...`) KEEPS ITS OWN
        # REDIRECTS: `env cat a > ../b` still writes ../b.
        p, after = inner
        p.writes = list(writes) + [w for w in p.writes if w not in writes]
        p.unknown_writes += unknown
        p.reads = list(reads) + p.reads
        if p.category == "read" and (p.writes or p.unknown_writes):
            p.category = "edit"
        return p, after

    # A RUNNER THAT RUNS ANY COMMAND (`RUNNERS`; rev2 run 61, F3): what it runs behind its own
    # options is not read; what it runs is reserved as it would be alone. `uv run` and `poetry
    # run` are read as what they run; the others keep their own reading.
    running = _runner_inner(prog, rest)
    if running is not None and running[0] == "unread":
        return part("other", why=running[1]), cwd
    if running is not None:
        if prog in ("uv", "poetry") and rest[0].lower() == "run":
            return carried(_simple(running[1], cwd, powershell))
        collecting = _SECRET_SEARCHES.set(None)
        try:
            inner, _ = _simple(running[1], cwd, powershell)
        finally:
            _SECRET_SEARCHES.reset(collecting)
        if inner.reserved:
            if holder is not None:
                holder.append(inner.reserved)
        elif inner.category == "other":
            return part("other", why=inner.why), cwd

    # A RECOGNISED READER'S OWN ARGUMENTS MAY RUN CODE OR WRITE (an awk program that runs,
    # pipes or redirects; a sed program beyond print, delete and substitute; curl's config
    # file; wget's `-e` commands): not read.
    plain = [shell_word(a, _READING_POWERSHELL.get()) or "" for a in rest]
    if prog == "awk" and not _awk_program_safe(plain):
        return part("other", why="an awk program that runs or writes"), cwd
    if prog == "sed":
        sed = _sed_reading(plain)
        if sed is None or not all(_sed_script_safe(x) for x in sed[0]):
            return part("other", why="a sed program that runs, reads or writes files"), cwd
    if prog == "curl" and (_long_given(rest, "config") or any(_short_flag(a, "K") for a in rest)):
        return part("other", why="curl reads its options from a file"), cwd
    if prog == "wget" and (_long_given(rest, "execute") or any(_short_flag(a, "e") for a in rest)):
        return part("other", why="wget runs startup commands"), cwd

    # A POWERSHELL EXPRESSION, not a command, and only in PowerShell: in
    # Bash a `$x` in program position RUNS what the variable holds. `$?`,
    # `$LASTEXITCODE -eq 0` (what `if (...)` leaves), `$c[10..40] -join "`n"`
    # (a slice of a file read into `$c`), `$_.FullName -notmatch '...'` (a
    # filter block's body), a bare `'----'` (output), or `$out = <command>`,
    # which is that command. Values, operators and property or index access
    # only; a method call other than the few that only compute
    # (`_PS_PURE_METHODS`), `&`, `.` and `Invoke-*` stay what they were.
    if powershell and rest[:1] == ["="] and _ps_value(args[0]) and len(rest) > 1:
        if not re.match(r"^\$(?:" + _PS_NAME + r"|\{" + _PS_NAME + r"\})$", args[0]):
            # A PROPERTY OR ITEM SET (`$x.IsReadOnly = $false`) changes the object, which may
            # be a file anywhere
            return part("other", why="it sets a property of an object"), cwd
        env = re.match(r"^\$\{?env:([A-Za-z_]\w*)\}?$", args[0], re.IGNORECASE)
        if env and _steering(env.group(1)):
            # `$env:GIT_TRACE = '...'` STEERS every later program, however it is spaced
            # (rev2 G9), as `GIT_TRACE=...` does in Bash
            return part("other", why="an environment setting changes what it runs "
                                     "or where it writes"), cwd
        return carried(_simple(rest[1:], cwd, powershell))
    if powershell and _ps_value(args[0]) and all(_ps_value(a) for a in rest):
        return _Part("read", "", list(writes), unknown, list(reads)), cwd
    if "$" in prog_raw or prog_raw.startswith("("):
        return part("other", why="the program is held in a variable", runs_in=cwd), cwd
    if _READING_POWERSHELL.get() and prog not in WRITERS and prog not in NETWORK:
        # AN ARRAY'S ITEMS are each a path read (`Get-Content a,.env` reads .env); a
        # writer's and a network cmdlet's arrays are split as they are bound
        rest = [q for a in rest for q in _ps_items(a)]
        paths = [a for a in rest if _looks_like_path(a)]

    # cd / Set-Location move the cwd for what follows
    if prog in {"cd", "pushd", "set-location", "sl", "push-location", "chdir"}:
        target = next((a for a in rest if not a.startswith("-")), None)
        new = resolve(target, cwd) if target else cwd
        return part("read"), (new if target else cwd)

    if prog in RUNNERS_OF_ANYTHING:
        return part("other", why=f"`{prog}` runs whatever it is given"), cwd

    if prog == "git":
        return _git(rest, cwd, part), cwd

    if prog in PYTHONS:
        flags = [a for a in rest if a.startswith("-")]
        kind, name, after_mod = _python_invocation(rest)
        if "-c" in flags or "-" in rest or kind == "code":
            return part("other", why="inline Python code"), cwd
        if kind == "unknown":
            return part("other", why=f"the interpreter option `{name}` is not read here"), cwd
        if kind == "module":
            mod = name.split(".")[0].lower()
            # A PACKAGE TOOL RUN AS A MODULE IS THAT TOOL (rev2 H1/H2): `python -m uv ...` and
            # `python -m uv.__main__ ...` run exactly what `uv ...` runs, so they are read as the
            # executable form is (what a runner launches reserved; `install` only for an exact
            # install form). Any other part of such a package (`uv.foo`) is not read.
            sub_mod = name.lower().partition(".")[2]
            if mod in PACKAGE_MODULES:
                if sub_mod not in ("", "__main__"):
                    return part("other", why=f"`python -m {name}` runs a part of `{mod}` "
                                             "that is not read here"), cwd
                return carried(_simple([mod, *after_mod], cwd, powershell))
            if mod in ("compileall", "py_compile"):
                # IT WRITES THE COMPILED FILES beside what it is given (`compileall ../x`
                # writes ../x/__pycache__), and with nothing given compiles every directory on
                # the module path (rev2 H4)
                places, unknown = _python_compile_operands(mod, after_mod)
                p = part("test", runs_in=_test_location(after_mod, cwd))
                p.unknown_writes += unknown
                for t in places:
                    r = resolve(t, cwd)
                    if r is None:
                        p.unknown_writes += 1
                    elif r not in p.writes:
                        p.writes.append(r)
                return p, cwd
            if mod in {"pytest", "unittest", "doctest", "ruff", "mypy", "pyflakes",
                       "pylint", "black", "isort", "tox", "nox", "coverage"}:
                # read as the tool itself is (T1): `python -m pytest --basetemp=../y` asks
                return tooled(part("test", runs_in=_test_location(after_mod, cwd)), mod,
                              after_mod)
            if mod == "json":
                # `json.tool IN OUT` WRITES OUT (rev2 G4): every operand past the first
                named, k, literal = [], 0, False
                operands = []
                while k < len(after_mod):
                    a = after_mod[k]
                    if literal or not a.startswith("-") or a == "-":
                        operands.append(a)
                    elif a == "--":
                        literal = True
                    elif a.startswith("--") and "=" not in a \
                            and _long_matches(a[2:], ("indent",)):
                        k += 1
                    k += 1
                named = operands[1:]
                p = part("read")
                for t in named:
                    r = resolve(t, cwd)
                    if r is None:
                        p.unknown_writes += 1
                    elif r not in p.writes:
                        p.writes.append(r)
                return p, cwd
            if mod in {"tabnanny", "this", "site", "platform", "sysconfig"}:
                return part("read"), cwd
            if mod in {"http", "venv", "virtualenv", "build", "twine", "webbrowser"}:
                return part("other", why=f"`python -m {mod}`"), cwd
            if not mod or mod in _PYTHON_STDLIB:
                return part("other", why=f"`python -m {mod}` is a standard-library tool whose "
                                         "writes are not read here"), cwd
            if not _python_workspace_module(name, rest, cwd):
                # AN INSTALLED PACKAGE'S TOOL (`python -m wheel unpack -d ../y`) is read as
                # nothing here: only the workspace's own module is run (rev2 K3)
                return part("other", why=f"`python -m {name}` is not the workspace's own "
                                         "module"), cwd
            return part("run", runs_in=cwd), cwd
        if kind == "none":
            return part("other", why="an interactive interpreter"), cwd
        r = resolve(name, cwd)
        if r is None:
            return part("other", why="the script's path is not known"), cwd
        # THE SCRIPT must be the workspace's own (rev2 L2: `python <stdlib>/tarfile.py -e`)
        return part("run", runs_in=cwd, reads=[*reads, r], code=[r]), cwd

    if prog in NODES:
        kind, why, code = _js_runtime(prog.split(".")[0], rest)
        if kind == "other":
            return part("other", why=why), cwd
        if kind in ("read", "install"):
            return part(kind), cwd
        script = _bun_package_script(rest) if prog.split(".")[0] == "bun" else None
        if script is not None:
            # `bun run <name>` IS THE WORKSPACE'S OWN SCRIPT only when the package.json bun reads
            # (inside, a place) has it: otherwise it runs an installed package's program
            where, has = _package_script(cwd, script)
            if not has:
                return part("other", why=f"`{script}` is not a script of the workspace's "
                                         f"package.json: bun runs an installed package's "
                                         f"program or a file of that name"), cwd
            code = [*code, where]
        # THE CODE IT RUNS must be the workspace's own: the script, each preloaded module and
        # test file is checked as a place it works (rev2 L2)
        places = []
        for word in code:
            r = resolve(word, cwd)
            if r is None:
                return part("other", why=f"where the code it runs (`{word}`) is is not "
                                         "known"), cwd
            places.append(r)
        return part(kind, runs_in=cwd, code=places), cwd

    if prog in PACKAGERS:
        sub = next((a for a in rest if not a.startswith("-")), "")
        if prog == "npx":
            tool = sub.split("@")[0].lower()
            if tool in TESTERS:
                return tooled(part("test", runs_in=cwd))
            if tool in BUILDERS:
                return tooled(part("build", runs_in=cwd))
            return part("other", why=f"`npx {sub}` may download and run a package"), cwd
        if sub in ("test", "t", "tst"):
            return tooled(part("test", runs_in=cwd))
        if sub in ("run", "run-script"):
            script = next((a for a in rest[rest.index(sub) + 1:]
                           if not a.startswith("-")), "")
            cat = "build" if script.startswith("build") else "test"
            return tooled(part(cat, runs_in=cwd))
        if sub in ("ls", "list", "outdated", "view", "why", "explain",
                   "--version", "-v", "config"):
            return part("read") if sub != "config" else part("other", why="npm config"), cwd
        if sub in ("install", "i", "ci", "add", "update", "upgrade", "remove",
                   "uninstall", "rm", "dedupe", "audit", "link"):
            return part("install"), cwd
        if sub in ("exec", "x", "dlx", "publish", "login", "adduser"):
            return part("other", why=f"`{prog} {sub}`"), cwd
        return tooled(part("build", runs_in=cwd))

    if prog in INSTALL_FORMS:
        reading = _install_form(prog, rest)
        if reading is None:
            return part("other", why=f"`{prog}` is read as an install only in an exact "
                                     "install form"), cwd
        return part(reading), cwd

    if prog in {"cargo", "go", "dotnet"}:
        sub = rest[0] if rest else ""
        if sub in ("test", "check", "vet", "clippy", "fmt"):
            return tooled(part("test", runs_in=cwd))
        if sub in ("build", "run"):
            return tooled(part("build", runs_in=cwd))
        if sub in ("install", "get", "add", "restore"):
            return part("install"), cwd
        return part("other", why=f"`{prog} {sub}`"), cwd

    if prog in TESTERS:
        return tooled(part("test", runs_in=_test_location(rest, cwd)))
    if prog in BUILDERS:
        return tooled(part("build", runs_in=cwd))
    if prog in NETWORK:
        runs = _network_runs(prog, plain)
        if runs:
            return part("other", why=runs), cwd
        # ITS OWN OUTPUT FILES (`curl -o`, `wget -P`, `scp host:f ../x`) are writes
        p = part("network")
        named, unnamed, here = _network_writes(prog, rest)
        if here:
            named = named + ([cwd] if cwd else [])
            unnamed += 0 if cwd else 1
        for t in named:
            r = resolve(t, cwd)
            if r is None:
                p.unknown_writes += 1
            elif r not in p.writes:
                p.writes.append(r)
        p.unknown_writes += unnamed
        return p, cwd

    if prog in WRITERS:
        targets, unk = _writer_targets(prog, rest)
        recursive = any(a.lower() in ("-r", "-rf", "-fr", "-recurse", "/s", "-force",
                                      "--recursive") or re.match(r"^-[a-z]*r", a.lower())
                        for a in rest if a.startswith("-") or a.startswith("/s"))
        res, unk = list(writes), unknown + unk
        for t in targets:
            r = resolve(t, cwd)
            if r is None:
                unk += 1
            else:
                res.append(r)
        if not targets and not unk:
            unk += 1
        deleting = prog in {"rm", "del", "erase", "rmdir", "rd", "remove-item", "ri"}
        cat = "delete" if deleting and recursive else "edit"
        return _Part(cat, prog, res, unk, list(reads)), cwd

    if prog in ("sleep", "start-sleep") and _the_system_program(prog_raw):
        # BATCH E (demoE E-8): A WAIT IS NOT A READ. It reads nothing, but it keeps the run
        # going (a deploy waits for the run that holds it, E-20): a program run where it is.
        return part("run"), cwd
    if (prog in READERS or (powershell and prog in PS_READERS)) \
            and _the_system_program(prog_raw):
        lower = [a.lower() for a in rest]
        if powershell and _ps_cmdlet(prog) and prog not in _PS_LOCAL_ONLY \
                and any(_ps_remote(a) for a in rest):
            return part("other", why="it acts on another machine, as someone else, or online"), cwd
        if any(re.match(r"^[\\/]{2}[^\\/]", a.strip("'\"")) for a in rest):
            return part("other", why="it reads from another machine"), cwd
        runs = _reader_runs(prog, plain)
        if runs:
            return part("other", why=runs), cwd
        # listing Win32_Product makes Windows check, and may reconfigure, every MSI
        # (a class held in a variable, or spelt with an escape, may be one)
        if prog in ("get-ciminstance", "gcim", "get-wmiobject", "gwmi") \
                and any("product" in a.replace("`", "") or "$" in a for a in lower):
            return part("other", why="listing installed products reconfigures them"), cwd
        sed = _sed_reading(rest) if prog == "sed" else None
        if sed is not None and sed[2]:
            files = sed[1]
            res, unk = list(writes), unknown
            for f in files:
                r = resolve(f, cwd)
                if r is None:
                    unk += 1
                else:
                    res.append(r)
            return _Part("edit", prog, res, unk or (0 if files else 1), list(reads)), cwd
        if prog in ("find",) and any(a in ("-delete", "-exec", "-execdir", "-ok",
                                           "-okdir", "-fprint", "-fprint0",
                                           "-fprintf", "-fls")
                                     for a in lower):
            return part("other", why="`find` with an action"), cwd
        if prog in ("foreach-object", "foreach", "%", "where-object", "where", "?") \
                and any("{" in a for a in rest):
            pass                    # the block's commands are their own statements
        if prog == "env":
            # `env NAME=value program` runs that program; with an option (`-i`, `-u`,
            # `-C dir`, `-S`) what it runs, and where, is not read
            inner = list(rest)
            while inner and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", inner[0]):
                if _steering(inner[0]):
                    return part("other", why="an environment setting changes what it runs "
                                             "or where it writes"), cwd
                inner.pop(0)
            if inner and inner[0].startswith("-"):
                return part("other", why="`env` with options"), cwd
            if inner:
                return carried(_simple(inner, cwd, powershell))
        if prog in ("command", "time") and rest:
            # `command [-p] program ...` RUNS that program, and is read as it; `command -v`
            # and `-V` only say what a name is. Any other option is not read.
            inner = list(rest)
            if prog == "command" and inner[0] in ("-p", "-P"):
                inner = inner[1:]
            if prog == "command" and inner[:1] and inner[0] in ("-v", "-V", "-pv", "-pV"):
                return part("read"), cwd
            if not inner or inner[0].startswith("-"):
                return part("other", why=f"`{prog}` with options"), cwd
            return carried(_simple(inner, cwd, powershell))
        # A READER THAT WRITES: `sort -o f`, `uniq in out`, `xxd in out`, `tree -o f`, `yq -i`
        named, unnamed = _reader_writes(prog, rest)
        if named or unnamed:
            res, unk = list(writes), unknown + unnamed
            for t in named:
                r = resolve(t, cwd)
                if r is None:
                    unk += 1
                elif r not in res:
                    res.append(r)
            return _Part("edit", prog, res, unk, list(reads)), cwd
        if prog == "tee":
            res, unk = list(writes), unknown
            for f in (a for a in rest if not a.startswith("-")):
                r = resolve(f, cwd)
                if r is None:
                    unk += 1
                else:
                    res.append(r)
            return _Part("edit", prog, res, unk, list(reads)), cwd
        if prog in ("out-file",):
            pass
        # A SEARCH'S FIRST POSITIONAL IS ITS PATTERN, not a file to read.
        if prog in {"grep", "egrep", "fgrep", "rg", "ag", "sed", "awk",
                    "select-string", "sls"} and not any(
                        a in ("-e", "-f", "--regexp", "-pattern") for a in lower):
            pos = [a for a in rest if not a.startswith("-")]
            paths = [a for a in paths if not pos or a != pos[0]]
        rp = [r for r in (resolve(a, cwd) for a in paths) if r]
        p = part("read")
        p.reads += rp
        # A READ OF THE SHELL'S OWN DIRECTORY, or of a relative path, with
        # that directory not reported: what it reads cannot be checked.
        # (`echo *` lists the directory: a pattern is not placeless)
        placeless = prog in PLACELESS and not any(c in a for a in rest for c in "*?[")
        p.reads_unplaced = cwd is None and (len(rp) < len(paths) if placeless
                                            else (not paths or len(rp) < len(paths)))
        return p, cwd

    return part("other", why=f"`{prog}` is not a program Mentis recognises"), cwd


#: The options with which `git branch` and `git tag` only list (exactly spelt): those that take
#: no value, those that take one (`--sort=x` or `--sort x`), and those that make the command
#: list whatever else it is given (its operands are then patterns).
_GIT_LIST_FLAGS = {
    "branch": {"-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "--show-current",
               "-i", "--ignore-case", "--column", "--no-column", "--color", "--no-color",
               "--omit-empty", "--no-abbrev", "-l", "--list"},
    "tag": {"-i", "--ignore-case", "--column", "--no-column", "--color", "--no-color",
            "--omit-empty", "-l", "--list"},
}
_GIT_LIST_VALUED = ("--contains", "--no-contains", "--merged", "--no-merged", "--points-at",
                    "--sort", "--format")
_GIT_LIST_IMPLIED = {"-l", "--list", "--contains", "--no-contains", "--merged", "--no-merged",
                     "--points-at"}


def _git_only_lists(sub: str, args: list[str]) -> bool:
    """Whether `git branch|tag <args>` ONLY LISTS: every option is a listing one, and an operand
    is a pattern only beside an option that makes it list -- `git branch -v x` CREATES branch
    x, `git tag -l -a x` is refused or makes a tag (N1's class)."""
    implied, operands, k = False, 0, 0
    while k < len(args):
        a = args[k]
        name = a.split("=", 1)[0]
        if a in _GIT_LIST_FLAGS[sub] or (sub == "tag" and re.fullmatch(r"-n\d*", a)):
            implied = implied or a in _GIT_LIST_IMPLIED or a.startswith("-n")
        elif name in _GIT_LIST_VALUED:
            implied = implied or name in _GIT_LIST_IMPLIED
            if "=" not in a and name in ("--sort", "--format"):
                k += 1                        # its value
        elif a.startswith("-"):
            return False
        else:
            operands += 1
        k += 1
    return not operands or implied


def _git(rest, cwd, part) -> _Part:
    # `git -C <dir>` and other global options before the subcommand
    where = cwd
    extra: list[str] = []
    missing = 0
    i = 0
    while i < len(rest) and rest[i].startswith("-"):
        if rest[i] == "-C" and i + 1 < len(rest):
            where = resolve(rest[i + 1], where)
            i += 2
            continue
        if rest[i].startswith("-C"):
            # `-C` with its directory attached is not git's spelling: not read
            return part("other", why="`git -C` with its directory attached")
        if rest[i] in ("-c",) and i + 1 < len(rest):
            # WHO A COMMIT IS BY is routine; any other setting can run code
            # (`core.pager`, `core.sshCommand`, hooks paths) and is not.
            key = rest[i + 1].strip("'\"").split("=", 1)[0].lower()
            if key not in ("user.name", "user.email", "commit.gpgsign",
                           "core.autocrlf", "color.ui", "advice.detachedhead"):
                return part("other", why="`git -c` sets configuration for the command")
            i += 2
            continue
        low = rest[i].lower()
        if low.startswith("--exec-path") or low.startswith("--config-env"):
            return part("other", why="`git` runs programs it is pointed to")
        # ANOTHER WORK TREE OR REPOSITORY is written where it is
        for name in ("--work-tree", "--git-dir"):
            if rest[i] == name:
                if i + 1 < len(rest):
                    extra.append(rest[i + 1])
                    i += 1
                else:
                    missing += 1
            elif rest[i].startswith(name + "="):
                extra.append(rest[i].split("=", 1)[1])
        i += 1
    sub = rest[i] if i < len(rest) else ""
    args = rest[i + 1:]
    p = part("read")
    p.program = "git"
    p.runs_in = where

    def written(targets: list[str], unknown: int = 0) -> None:
        p.unknown_writes += unknown
        for t in targets:
            r = resolve(t, where)
            if r is None:
                p.unknown_writes += 1
            elif r not in p.writes:
                p.writes.append(r)

    # A SUBCOMMAND THAT RUNS WHAT IT IS GIVEN, or changes more than its repository (the
    # closed set read from git's manual, permsec 12-04; the native `git_runs` holds the same)
    plain = [shell_word(a, _READING_POWERSHELL.get()) or a for a in args]
    runs = (
        (sub == "rebase" and (_long_given(plain, "exec") or "x" in _short_options(plain, "xsXCS")))
        or (sub == "bisect" and plain[:1] == ["run"])
        or (sub == "grep" and (_long_given(plain, "open-files-in-pager")
                               or any(a.startswith("-O") for a in plain)
                               or "O" in _short_options(plain, "efABCmO")))
        or (sub == "maintenance" and plain[:1] and plain[0] in (
            "register", "unregister", "start", "stop"))
        or (sub == "submodule" and "foreach" in plain)
        or (sub in ("fetch", "pull", "push", "ls-remote", "archive", "clone", "submodule")
            and _long_given(plain, "upload-pack", "receive-pack", "exec"))
        or (sub == "apply" and _long_given(plain, "unsafe-paths")))
    if runs:
        return part("other", why=f"`git {sub}` runs a program or acts beyond its repository")
    # FILES A COMMAND WRITES BESIDES ITS REPOSITORY: `--output`, `format-patch -o`,
    # `archive -o`, `apply --build-fake-ancestor=<index file>` (rev2 H5)
    outputs, unnamed = _option_values(args, "o" if sub in ("format-patch", "archive") else "",
                                      ("output", "output-directory")
                                      + (("build-fake-ancestor",) if sub == "apply" else ()))
    written(extra + outputs, missing + unnamed)
    if sub in ("clone", "init"):
        if any(a in ("-c", "-u") for a in args) \
                or _long_given(args, "config", "template", "upload-pack"):
            return part("other", why=f"`git {sub}` runs or configures what it is given")
        separate, unnamed = _option_values(args, "", ("separate-git-dir",))
        valued = {"-b", "-o", "-j", "--branch", "--origin", "--depth", "--reference",
                  "--reference-if-able", "--jobs", "--filter", "--shallow-since",
                  "--shallow-exclude", "--separate-git-dir", "--server-option",
                  "--bundle-uri", "--object-format", "--initial-branch", "--shared"}
        operands, k = [], 0
        while k < len(args):
            if args[k] in valued:
                k += 2
                continue
            if not args[k].startswith("-"):
                operands.append(args[k])
            k += 1
        # every operand past the repository: an abbreviated valued option (`--br main`) is not
        # skipped here, so its value is read as a place written too, never instead of one
        target = operands[1:] if sub == "clone" else operands
        if target:
            written(separate + target, unnamed)
        elif where is None:
            written(separate, unnamed + 1)
        else:
            written(separate + [where], unnamed)
    if sub in _GIT_REMOTE:
        if sub == "remote" and (not args or args[0] in ("-v", "show", "get-url")):
            p.category = "read"
        elif sub == "submodule" and args[:1] == ["status"]:
            p.category = "read"
        else:
            p.category = "git-remote"
        return p
    if sub == "config":
        p.category = ("read" if any(a in ("--get", "--list", "-l", "--get-all",
                                          "--show-origin") for a in args)
                      else "other")
        p.why = None if p.category == "read" else "`git config` changes settings"
        return p
    # WHAT ONLY LISTS: `git stash` alone is `git stash push` and `git tag -a` makes a tag (N1),
    # so each subcommand has its own listing forms
    listing = {
        "stash": ("list", "show"),
        "worktree": ("list",),
    }
    if sub in listing and (args[0] if args else None) in listing[sub]:
        return p
    if sub in ("branch", "tag") and _git_only_lists(sub, args):
        return p
    # `git reflog` shows, unless told to expire, delete or drop entries; a word that may be a
    # subcommand not known here is not read as a reference
    reflog_shows = sub == "reflog" and not any(a in ("expire", "delete", "drop") for a in args) \
        and (not args or args[0] in ("show", "list", "exists") or args[0].startswith("-"))
    if sub in _GIT_READ and (sub != "reflog" or reflog_shows):
        return p
    if sub in _GIT_LOCAL or sub == "reflog":
        destructive = (sub == "reset" and _long_given(args, "hard")) or sub == "clean" \
            or (sub == "branch" and any(a in ("-D", "--delete --force") for a in args)) \
            or (sub == "checkout" and ("--" in args or "." in args)) \
            or (sub == "restore") or (sub == "stash" and args[:1] in (["drop"], ["clear"])) \
            or (sub == "worktree" and args[:1] == ["remove"] and _long_given(args, "force")) \
            or (sub == "reflog" and any(a in ("expire", "delete", "drop") for a in args))
        p.category = "delete" if destructive else "git"
        p.runs_in = where
        if where is None:
            p.unknown_writes += 1
        elif where not in p.writes:
            p.writes.append(where)
        if sub in ("mv", "rm", "checkout", "restore", "clean"):
            # THE FILES IT MOVES, REMOVES, CHECKS OUT, RESTORES OR CLEANS are written where they
            # are, which a workspace inside a larger repository may not hold (`git mv README.md
            # ../x`, `git checkout -- ../x`); a pathspec with magic (`:/x`, `:(top)x`) names its
            # place from the repository's root: where is not known here (permsec follow-up, N1)
            operands = [a for a in args if not a.startswith("-")]
            magic = [a for a in operands if a.strip("'\"").startswith(":")]
            written([a for a in operands if a not in magic],
                    len(magic) + (0 if operands or sub not in ("mv", "rm") else 1))
            if _long_given(args, "pathspec-from-file"):
                p.unknown_writes += 1
        if sub == "worktree" and args[:1] in (["add"], ["move"]):
            # every operand: `worktree add -b name ../wt` creates ../wt
            dests = [a for a in args[1:] if not a.startswith("-")]
            written(dests, 0 if dests else 1)
        return p
    p.category = "other"
    p.why = f"`git {sub}` is not a subcommand Mentis recognises"
    return p


# ---------------------------------------------------------------------------
# a request, described


#: A READ-ONLY PUBLIC WEB OPERATION through the runtime's own web tool: a
#: search query, or a public page fetched by URL (docs/run-consent.md,
#: "Research"). Allowed only by a request that asks for research; never by a
#: category of consent, and never for a shell command (`curl` stays
#: `network`).
RESEARCH = "research"
_MAX_QUERY = 400
_MAX_URL = 2048
#: what a query or URL must not carry: a local path or a share, so a search
#: is not a way to send local files or Brain content out
_LOCAL = re.compile(r"(?i)(\b[a-z]:[\\/]|\\\\|(?<![\w.])/[a-z]/|file:|appdata|\.ssh|corpus\.db|mentis-corpus)")


def research_of(raw: dict, title: str) -> tuple[str, str] | None:
    """("search", query) or ("page", url) when a fetch is a read-only public
    web operation, else None (it stays `network`). Fails closed: anything
    that could carry local data, credentials, a write or a non-public host
    is not research."""
    import ipaddress
    from urllib.parse import urlsplit
    if any(k in raw for k in ("body", "data", "headers", "files", "upload", "json")):
        return None
    method = str(raw.get("method") or "GET").upper()
    if method not in ("GET", "HEAD"):
        return None
    url = raw.get("url") if isinstance(raw.get("url"), str) else None
    query = raw.get("query") if isinstance(raw.get("query"), str) else None
    if url is None and query is None:
        m = re.match(r'^(?:Search|Web search)\s*:?\s*"(.+)"$', title or "", re.S)
        if m:
            query = m.group(1)
    if query is not None and url is None:
        q = query.strip()
        if not q or len(q) > _MAX_QUERY or _LOCAL.search(q):
            return None
        return ("search", q)
    if url is None or len(url) > _MAX_URL or _LOCAL.search(url.split("?", 1)[0]) \
            or (len(url.split("?", 1)) > 1 and _LOCAL.search(url.split("?", 1)[1])):
        return None
    parts = urlsplit(url)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        return None
    if parts.username or parts.password:
        return None
    host = parts.hostname.lower()
    if host in ("localhost",) or host.endswith((".local", ".localhost", ".internal", ".lan")):
        return None
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        ip = None
    if ip is not None and not ip.is_global:
        return None
    if "." not in host and ip is None:
        return None
    return ("page", url)


def describe(request: dict, *, cwd: str | None, workspaces: list[str],
             categories=DEFAULT_CATEGORIES, protected: list[str] | None = None,
             run_workspace: str | None = None,
             shell: str | None = None) -> Operation:
    """One permission request as an operation, checked against these
    workspaces and permitted categories."""
    roots = protected if protected is not None else protected_roots()
    # THE RUN'S OWN FILES as MARS declared them for its session (accept6 D2)
    token = _OWN_FILES.set(own_file_dirs(request.get("own_files"), roots))
    try:
        return _describe(request, cwd=cwd, workspaces=workspaces, categories=categories,
                         protected=roots, run_workspace=run_workspace, shell=shell)
    finally:
        _OWN_FILES.reset(token)


def _describe(request: dict, *, cwd: str | None, workspaces: list[str],
              categories, protected: list[str], run_workspace: str | None,
              shell: str | None) -> Operation:
    tool = request.get("tool_call") or {}
    kind = tool.get("kind")
    title = " ".join(str(tool.get("title") or "").split())
    raw = tool.get("raw_input")
    if raw is None:
        raw = tool.get("rawInput")
    raw = raw if isinstance(raw, dict) else ({"command": raw} if isinstance(raw, (str, list)) else {})
    tool_metas = [m for m in (tool.get("field_meta"), tool.get("_meta"))
                  if isinstance(m, dict)]
    request_metas = [m for m in (request.get("field_meta"), request.get("_meta"))
                     if isinstance(m, dict)]
    observed_shell = next((mars_tool.get("shell") for meta in tool_metas
                           if isinstance((mars_tool := meta.get("mars/tool")), dict)
                           and mars_tool.get("shell") in ("powershell", "bash")), None)
    claude_name = next(((meta.get("claudeCode") or {}).get("toolName")
                        for meta in [*tool_metas, *request_metas]
                        if isinstance(meta.get("claudeCode"), dict)), None)
    if claude_name is None and isinstance(tool.get("claudeCode"), dict):
        claude_name = tool["claudeCode"].get("toolName")
    if claude_name is None and isinstance(request.get("claudeCode"), dict):
        claude_name = request["claudeCode"].get("toolName")
    claude_shell = (claude_name.lower() if isinstance(claude_name, str)
                    and claude_name.lower() in ("powershell", "bash") else None)
    # A SHELL NAMED BUT NOT KNOWN (`sh`, `cmd`, `zsh`) is not read as Bash: the command must
    # read the same as Bash and PowerShell, as with none reported (the native reader's rule)
    shell = shell if isinstance(shell, str) and shell.lower() in ("bash", "powershell") else None
    command_shell = observed_shell or claude_shell or shell
    # THE NAME MARS OBSERVED FOR THIS CALL (`mars/tool.name`): codex's approval request for
    # an MCP call carries only its id, and MARS gives it the name the call started with
    # (`mcp__<server>__<tool>`, round 2 E).
    # A request that carries a command is that command, whatever name it was given: the
    # name is taken from the call's title, never a reason to pass a command as a tool.
    mars_name = next((mars_tool.get("name") for meta in tool_metas
                      if isinstance((mars_tool := meta.get("mars/tool")), dict)
                      and isinstance(mars_tool.get("name"), str)), None)
    if raw.get("command") is not None:
        mars_name = None
    tool_name = claude_name or tool.get("name") or mars_name
    says = raw.get("description") if isinstance(raw.get("description"), str) else None
    declared_cwd = request.get("shell_cwd") if "shell_cwd" in request else cwd
    here = (raw.get("cwd") if isinstance(raw.get("cwd"), str)
            and os.path.isabs(raw["cwd"]) else declared_cwd)
    roots = protected if protected is not None else protected_roots()
    locs = [loc.get("path") for loc in tool.get("locations") or ()
            if isinstance(loc, dict) and isinstance(loc.get("path"), str)]

    # THE RUN'S OWN MENTIS TOOLS. Every one is checked again by `/api/worker`
    # against the run's grant; asking the owner first adds nothing.
    # The identity comes only from what the runtime or MARS names (claudeCode.toolName, the
    # call's `name`, `mars/tool`), never from a title: gemini-cli titles a shell call with its
    # command and another server's tool with its `command` argument.
    # Only a plain `mcp__mentis__<tool>` is one (not another server's, not a look-alike server
    # such as `mcp__mentisx__` or `mcp__mentis__a__b`), and a request that carries a command is
    # that command, whatever it is named (the native reader's `mentis_tool`, mcpfix 2026-12-04).
    mcp_name = tool_name
    if raw.get("command") is None and _mentis_tool_name(mcp_name):
        op = Operation(summary=f"Use its Mentis tool {mcp_name[len('mcp__mentis__'):]}",
                       action="mentis", category="mentis", kind=kind,
                       tool=mcp_name, tool_label=mcp_name[len("mcp__mentis__"):],
                       agent_says=says, within=True, in_workspaces=True,
                       tools=[mcp_name])
        return op

    command = raw.get("command")
    if command is not None and not isinstance(command, (str, list, tuple)):
        command = None
    if command is None and kind == "execute" and title:
        command = title
    if command is not None:
        return _describe_command(command, kind=kind, cwd=here, says=says,
                                 workspaces=workspaces, categories=categories,
                                 roots=roots, shell=command_shell,
                                 run_workspace=run_workspace)

    # A FILE TOOL: read, edit, delete, move, search -- by its locations
    paths = [p for p in (locs or [raw.get("file_path") or raw.get("path") or raw.get("notebook_path")])
             if isinstance(p, str) and p]
    paths = [os.path.normpath(p if os.path.isabs(p) else os.path.join(here or "", p))
             for p in paths] if paths else []
    label = (tool_name or kind or "tool")
    if kind in ("read", "search", "think"):
        op = Operation(summary=_files_summary("Read", paths, here) if paths else
                       f"{'Search' if kind == 'search' else 'Read'} files",
                       action="read", category="read", kind=kind, resources=paths,
                       tool=f"{label}".lower(), tool_label=label, agent_says=says,
                       tools=[label.lower()])
        _check(op, writes=[], unknown=0, runs_in=None, reads=paths,
               workspaces=workspaces, categories=categories, roots=roots)
        return op
    if kind in ("edit", "delete", "move"):
        verb = {"edit": "Edit", "delete": "Delete", "move": "Move"}[kind]
        op = Operation(summary=_files_summary(verb, paths, here) if paths else f"{verb} a file",
                       action=kind, category="edit", kind=kind, resources=paths,
                       tool=label.lower(), tool_label=label, agent_says=says,
                       tools=[label.lower()])
        _check(op, writes=paths, unknown=0 if paths else 1, runs_in=None, reads=[],
               workspaces=workspaces, categories=categories, roots=roots)
        return op
    if kind == "fetch":
        found = research_of(raw, title)
        if found is not None:
            what, target = found
            summary = (f'Search the web for "{target}"' if what == "search"
                       else f"Read the public page {target}")
            op = Operation(summary=summary, action=what, category=RESEARCH, kind=kind,
                           resources=[target], tool=label.lower(), tool_label=label,
                           agent_says=says, tools=[label.lower()])
            op.outside = ["web research is not part of this request"]
            return op
        url = raw.get("url") or title
        op = Operation(summary=f"Fetch {url}" if url else "Fetch from the network",
                       action="fetch", category="network", kind=kind,
                       resources=[str(url)] if url else [], tool=label.lower(),
                       tool_label=label, agent_says=says, tools=[label.lower()])
        _check(op, writes=[], unknown=0, runs_in=None, reads=[],
               workspaces=workspaces, categories=categories, roots=roots)
        return op
    op = Operation(summary=f"Use {title or label}", action="other", category="other",
                   kind=kind, resources=paths, tool=(tool_name or title or kind or "tool").lower(),
                   tool_label=tool_name or title or kind or "a tool", agent_says=says,
                   tools=[(tool_name or title or kind or "tool").lower()])
    op.outside = ["Mentis does not recognise this kind of operation"]
    return op


def _mentis_tool_name(name: object) -> bool:
    """Whether `name` is plainly one of the run's own Mentis tools: `mcp__mentis__<tool>`,
    `<tool>` of ASCII letters, digits, `_` and `-`, starting with a letter or digit, with no
    `__` in it (so no other server, such as `mentis_` or `mentis__a`, can be read as it)."""
    if not isinstance(name, str) or not name.startswith("mcp__mentis__"):
        return False
    rest = name[len("mcp__mentis__"):]
    return bool(rest) and rest[0].isascii() and rest[0].isalnum() and "__" not in rest and all(
        c.isascii() and (c.isalnum() or c in "_-") for c in rest)


def _files_summary(verb: str, paths: list[str], cwd: str | None) -> str:
    shown = [_short(p, cwd) for p in paths[:3]]
    more = f" and {len(paths) - 3} more" if len(paths) > 3 else ""
    return f"{verb} {', '.join(shown)}{more}"


def _short(path: str, cwd: str | None) -> str:
    if cwd and inside(path, cwd):
        rel = os.path.relpath(path, cwd)
        return rel if rel != "." else os.path.basename(path) or path
    return path


_VERBS = {"read": "Read", "edit": "Edit", "delete": "Delete", "test": "Run tests",
          "build": "Build", "run": "Run", "git": "Git", "git-remote": "Git (remote)",
          "network": "Network", "install": "Install packages", "other": "Run"}


def _describe_command(command, *, kind, cwd, says, workspaces, categories, roots,
                      shell, run_workspace, _depth: int = 0) -> Operation:
    # A SHELL WRAPPER (`powershell.exe -Command '...'`, `bash -lc '...'`,
    # `cmd /c ...`) IS THE COMMAND IT RUNS, classified exactly as that command
    # would be on its own, in the wrapper's shell; one Mentis cannot read with
    # confidence is not read at all (round 2 E).
    unwrapped = wrapped_command(command, shell) if _depth < 2 else None
    display = command if isinstance(command, str) else _unwrap(command)
    if unwrapped is UNREADABLE_WRAPPER or (display is None and unwrapped is None):
        return _cannot_read(display if display is not None else " ".join(map(str, command)),
                            kind=kind, cwd=cwd, says=says,
                            shell_name=("PowerShell" if (shell or "").lower() == "powershell"
                                        else shell or "shell"))
    if unwrapped is not None:
        inner, inner_shell = unwrapped
        op = _describe_command(inner, kind=kind, cwd=cwd, says=says, workspaces=workspaces,
                               categories=categories, roots=roots, shell=inner_shell,
                               run_workspace=run_workspace, _depth=_depth + 1)
        op.command = display
        return op
    command = display
    if shell is None:
        bash = _describe_command_as(command, kind=kind, cwd=cwd, says=says,
                                    workspaces=workspaces, categories=categories,
                                    roots=roots, shell_name="bash",
                                    run_workspace=run_workspace)
        powershell = _describe_command_as(
            command, kind=kind, cwd=cwd, says=says, workspaces=workspaces,
            categories=categories, roots=roots, shell_name="PowerShell",
            run_workspace=run_workspace)
        agreed = (bash.category, bash.within, bash.outside, bash.in_workspaces) == (
            powershell.category, powershell.within, powershell.outside,
            powershell.in_workspaces)
        if agreed and not (_unreadable(bash) or _unreadable(powershell)):
            bash.tool = bash.tool.replace("bash", "shell", 1)
            bash.tools = ["shell" if p == "bash" else p for p in bash.tools]
            bash.summary = bash.summary.replace("bash", "shell")
            return bash
        return _cannot_read(command, kind=kind, cwd=cwd, says=says,
                            shell_name="shell")
    shell_name = "PowerShell" if shell.lower() == "powershell" else "bash"
    return _describe_command_as(command, kind=kind, cwd=cwd, says=says,
                                workspaces=workspaces, categories=categories,
                                roots=roots, shell_name=shell_name,
                                run_workspace=run_workspace)


def _cannot_read(command, *, kind, cwd, says, shell_name) -> Operation:
    op = Operation(summary=f"Run a {shell_name} command Mentis cannot read safely",
                   action="run", category="other", kind=kind, command=command,
                   cwd=cwd, agent_says=says, tool=shell_name.lower(),
                   tool_label=shell_name, tools=[shell_name.lower()])
    op.outside = ["it uses shell syntax whose meaning is not reported or cannot "
                  "be read safely"]
    return op


def _unreadable(op: Operation) -> bool:
    return op.category == "other" and any("cannot be read" in reason for reason in op.outside)


def _describe_command_as(command, *, kind, cwd, says, workspaces, categories, roots,
                         shell_name, run_workspace) -> Operation:
    toks = tokens(command, powershell=shell_name.lower() == "powershell")
    reading = _READING_POWERSHELL.set(shell_name.lower() == "powershell")
    try:
        unreadable = toks is None or (shell_name.lower() == "powershell" and (
            _ps_unverifiable(command)
            or any(_ps_quoted_parameter(s[0]) for s in _linked_statements(toks))))
    finally:
        _READING_POWERSHELL.reset(reading)
    if unreadable:
        return _cannot_read(command, kind=kind, cwd=cwd, says=says,
                            shell_name=shell_name)
    # POWERSHELL EXPRESSIONS ARE READ AS ONLY COMPUTING only in PowerShell,
    # and only in a command that invokes nothing they do not show.
    expressions = shell_name.lower() == "powershell" and not _ps_invokes(command)
    parts = []
    secret_hits: list[str] = []
    unclear_search: str | None = None
    # WHERE EACH STATEMENT MAY RUN. A directory change is certain only for the statements
    # its own `&&` chain guards, and only when nothing before it decides whether it runs;
    # anywhere else it may have failed, run in a subshell or a pipeline, or not run at
    # all, so what follows is judged in every directory it could be in.
    looping = any(t.lower() in _LOOPS for t in toks)
    base: list[str | None] = [cwd]
    chain: list[str | None] | None = None
    # WHERE THE COMMAND MEANS TO BE: every change taken as made.
    hopeful: str | None = cwd
    # A STRAIGHT-LINE command (no condition, loop, `||` or background job) at the top level
    # leaves a change to an existing directory made for everything after it.
    straight = not any(t.lower() in _CONTROL or t in ("||", "&") for t in toks)

    def join(places: list[str | None], more: list[str | None]) -> None:
        places += [m for m in more if m not in places]

    windows_places: list[str | None] = []
    reading = _READING_POWERSHELL.set(shell_name.lower() == "powershell")
    windows = _BASH_WINDOWS_PLACES.set(windows_places)
    try:
        linked = list(_linked_statements(toks))
        for k, (words, before, after, negated, groups) in enumerate(linked):
            # `&>` and `&>>` (adjacent) are read as the redirects they are by `tokens`: an `&`
            # left as a separator is a background job, `cmd & > f` too (rev2 run 61, F1)
            background = after == "&"
            continues = after == "&&"
            here_set = chain if chain is not None else base
            remote = None
            if shell_name.lower() == "powershell":
                words = _ps_words(words)
                name = os.path.basename(words[0].lstrip("&").strip("'\"").replace("\\", "/")).lower() \
                    if words else ""
                if _ps_cmdlet(name) and name not in _PS_LOCAL_ONLY \
                        and any(_ps_remote(a) for a in words[1:]):
                    remote = _Part("other", name, runs_in=hopeful,
                                   why="it acts on another machine, as someone else, or online")
            if remote is not None:
                parts.append(remote)
            else:
                readings = []
                for place in [hopeful] + [h for h in here_set if h != hopeful]:
                    # A RECURSIVE SEARCH OF A DIRECTORY HOLDING SECRETS reads them though
                    # it names only the directory (round 2, `secret_search`): every program
                    # the statement runs, carried or not, where it means to run (`_simple`).
                    searches: list | None = [] if place == hopeful else None
                    collecting = _SECRET_SEARCHES.set(searches)
                    try:
                        readings.append(_simple(words, place, expressions)[0])
                    finally:
                        _SECRET_SEARCHES.reset(collecting)
                    for searched in searches or ():
                        secret_hits += searched.secrets
                        if searched.unclear and unclear_search is None:
                            unclear_search = searched.unclear
                parts.append(_merge_parts(readings[0], readings[1:]))
                if shell_name.lower() == "powershell" and before == "|" \
                        and _ps_piped_source(words):
                    parts[-1].unknown_writes += 1
                    if parts[-1].category == "read":
                        parts[-1].category = "edit"
            if background:
                # BATCH E (demoE E-17): A BACKGROUND JOB outlives the command that starts it
                parts[-1].reserved = parts[-1].reserved or RESERVED_BACKGROUND
                if parts[-1].category == "read":
                    parts[-1].category = "run"
            intended = _directory_change(words, [hopeful], looping)
            targets = _directory_change(words, here_set, looping)
            if targets is not None:
                hopeful = intended[0] if intended else None
                alone = before in (None, ";", "\n", "(", "{") \
                    or (before == "&&" and chain is not None)
                made = straight and groups == 0 and chain is None \
                    and before in (None, ";", "\n") and after in (None, ";", "\n") \
                    and not negated and all(t is not None and os.path.isdir(t) for t in targets)
                if made:
                    base = list(targets)
                elif alone and continues and not negated:
                    chain = targets
                else:
                    if chain is not None:
                        join(base, chain)
                        chain = None
                    join(base, targets)
            elif not continues and chain is not None:
                join(base, chain)
                chain = None
    finally:
        _READING_POWERSHELL.reset(reading)
        _BASH_WINDOWS_PLACES.reset(windows)
    if not parts:
        parts = [_Part("read", "")]
    rank = ["other", "delete", "network", "install", "git-remote", "edit", "git",
            "run", "build", "test", RESEARCH, "read"]
    cats = [p.category for p in parts]
    main = min(cats, key=rank.index)
    # THE TOOL IS THE ONE DOING WHAT THE OPERATION IS NAMED FOR, first.
    ordered = sorted(parts, key=lambda p: p.category != main)
    programs = list(dict.fromkeys(p.program for p in ordered if p.program
                                  and not (p.category == "read" and p.program in READERS)))
    if not programs:
        programs = list(dict.fromkeys(p.program for p in parts if p.program)) or [shell_name.lower()]
    writes = [w for p in parts for w in p.writes]
    unknown = sum(p.unknown_writes for p in parts)
    reads = [r for p in parts for r in p.reads]
    runs_in = [p.runs_in for p in parts
               if p.category in ("test", "build", "run", "git", "other")
               or p.program == "git"] + [None for p in parts if p.reads_unplaced] \
        + [r for p in parts for r in p.more_runs_in] \
        + (windows_places if writes or unknown else [])
    resources = list(dict.fromkeys(writes or reads or [r for r in runs_in if r]))
    op = Operation(summary="", action=main, category=main, kind=kind,
                   resources=resources, command=command, cwd=cwd, agent_says=says,
                   tool=":".join([shell_name.lower(), programs[0]]) if programs else shell_name.lower(),
                   tool_label=programs[0] if programs else shell_name, parts=cats,
                   tools=programs)
    # WHERE THE PART THAT DECIDES IT RUNS, not where the command started: a
    # command that sets its own directory (`Set-Location C:\repo; pytest`)
    # runs there, and the question names it.
    deciding = [p.runs_in for p in parts if p.category == main and p.runs_in]
    summary_cwd = (deciding[-1] if deciding else
                   cwd or next((p.runs_in for p in parts if p.runs_in), None))
    op.summary = _command_summary(op, parts, summary_cwd, shell_name)
    # THE CODE IT RUNS is checked as where it runs is (rev2 L2); it is not a resource shown
    code = [c for p in parts for c in p.code]
    _check(op, writes=writes, unknown=unknown,
           runs_in=runs_in + code, reads=reads, workspaces=workspaces,
           categories=categories, roots=roots, cwd=cwd, parts=parts)
    if secret_hits:
        op.outside.insert(0, f"it searches files that hold secrets without excluding them, "
                             f"such as {secret_hits[0]}: it touches a protected location, and "
                             f"credentials are never part of a task (exclude them, e.g. "
                             f"--exclude=.env, or search named files)")
        op.within = op.in_workspaces = False
        op.offer_workspace = None
    elif unclear_search:
        # NOT CONFIDENT = PROTECTED: a recursive search Mentis cannot read is
        # answered as if it touched a secret (round 2 review, H1).
        op.outside.insert(0, f"it is a recursive search Mentis cannot read with confidence "
                             f"({unclear_search}): it may read secret files, so "
                             f"it is treated as touching a protected location (name the "
                             f"directory and the files, or exclude secrets, e.g. "
                             f"--exclude=.env)")
        op.within = op.in_workspaces = False
        op.offer_workspace = None
    return op


def _command_summary(op: Operation, parts: list[_Part], cwd, shell_name) -> str:
    cat = op.category
    where = (f" in {_short(cwd, None)}" if cwd else
             " in its shell's current directory (not reported)")
    if cat == "read":
        shown = [_short(r, cwd) for r in op.resources[:2]]
        return (f"Read {', '.join(shown)}" + (" and more" if len(op.resources) > 2 else "")
                if shown else f"Look at files{where}") + f" ({', '.join(op.tools[:3]) or shell_name})"
    if cat in ("edit", "delete"):
        targets = [_short(w, cwd) for w in op.resources[:3]]
        verb = "Delete" if cat == "delete" else "Write"
        if targets:
            return f"{verb} {', '.join(targets)}" + (" and more" if len(op.resources) > 3 else "") \
                + f" with {op.tool_label}"
        return f"{verb} files with {op.tool_label} (the target is not known until it runs)"
    if cat == "test":
        return f"Run tests or checks with {op.tool_label}{where}"
    if cat == "build":
        return f"Build with {op.tool_label}{where}"
    if cat == "run":
        script = next((r for p in parts for r in p.reads if p.category == "run"), None)
        return f"Run {_short(script, cwd) if script else op.tool_label}{where}"
    if cat == "git":
        return f"Change the Git repository{where} ({' '.join(op.tools[:2])})"
    if cat == "git-remote":
        return f"Talk to a Git remote{where} (fetch, pull or push)"
    if cat == "network":
        return f"Reach the network with {op.tool_label}"
    if cat == "install":
        return f"Install or change packages with {op.tool_label}{where}"
    why = next((p.why for p in parts if p.category == "other" and p.why), None)
    return f"Run {op.tool_label}{where}" + (f" ({why})" if why else "")


def _check(op: Operation, *, writes, unknown, runs_in, reads, workspaces, categories,
           roots, cwd=None, parts=None) -> None:
    """Fill `within`, `outside`, `in_workspaces`, `workspace`, `offer_workspace`."""
    outside: list[str] = []
    ws = [w for w in workspaces if w]
    touched = list(writes) + [r for r in (runs_in or []) if r]
    # A READ of the run's own saved files is its own (accept6 D2); never a write or a run
    protected_hit = [p for p in [*touched, *(r for r in reads if not own_file(r))]
                     if is_protected(p, roots)]
    if protected_hit:
        outside.append(f"it touches a protected location ({protected_hit[0]}): "
                       f"Brains, MARS data and credentials are never part of a task")
    # paths written or run in must be inside a workspace
    not_in = [p for p in touched if not any(inside(p, w) for w in ws)]
    if runs_in is not None and None in runs_in:
        outside.append("where it runs is not reported (start the command by setting "
                       "an absolute directory)")
    if unknown:
        outside.append("what it writes is held in a variable or not named, so it "
                       "cannot be checked")
    if not_in:
        outside.append(f"it works outside the approved workspaces ({not_in[0]})")
    guarded = [p for p in writes for w in ws if inside(p, w) and is_guarded(p, w)]
    if guarded:
        outside.append(f"it changes {guarded[0]}, which can run code or change "
                       f"permissions later")
    # WHAT NO TASK'S CONSENT COVERS (`_reserved`): the owner decides it, in every mode
    # that asks, whatever categories the task was given
    reserved = next((p.reserved for p in (parts or []) if p.reserved), None)
    if reserved:
        outside.append(f"{reserved}: {RESERVED_SUFFIX}")
    cats = list(dict.fromkeys(parts and [p.category for p in parts] or [op.category]))
    blocked = [c for c in cats if c not in ("read", "mentis") and c not in categories]
    other_parts = [p for p in (parts or []) if p.category == "other"]
    if op.category == "other" and not other_parts and not outside:
        outside.append("Mentis does not recognise what this does")
    op.in_workspaces = not (protected_hit or not_in or unknown or guarded
                            or (runs_in is not None and None in runs_in))
    if blocked:
        names = ", ".join(c for c in blocked if c != "other")
        if names:
            outside.append(f"its kind of operation ({names}) is not permitted for this task")
        if "other" in blocked:
            whys = [p.why for p in other_parts if p.why]
            outside.append("it does something Mentis cannot classify"
                           + (f": {whys[0]}" if whys else ""))
    op.outside = outside
    op.within = not outside
    home = next((w for w in ws if any(inside(p, w) for p in touched)), None) \
        or next((w for w in ws if cwd and inside(cwd, w)), None)
    op.workspace = home
    # OFFER A WORKSPACE only when where it works is the one thing wrong
    if not_in and not (protected_hit or unknown or guarded or blocked):
        roots_of = {repository_root(p) for p in not_in}
        roots_of.discard(None)
        if len(roots_of) == 1:
            cand = roots_of.pop()
            if cand and not is_protected(cand, roots) and len(cand) > 3 \
                    and os.path.normcase(cand) != os.path.normcase(os.path.expanduser("~")):
                op.offer_workspace = cand


def read_only(op: Operation) -> bool:
    """Wholly a read of nothing protected: what the run's grant already covers."""
    if op.category not in ("read",):
        return False
    return not any("protected" in o or "where it runs is not reported" in o
                   for o in op.outside)
