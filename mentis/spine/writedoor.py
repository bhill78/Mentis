"""THE ONE WRITE DOOR (M2 of the Rust-first plan; contract
`docs/rust/contracts/write-door.md`). Removed at M7, when Python no longer writes.

With `MENTIS_WRITE_DOOR=rust` a `Store` never opens `BEGIN IMMEDIATE` itself.
Each of its transactions is a transaction of the front's one Rust writer
instead, carried on one loopback connection to the front's
`POST /private/write` (the boot secret, as `/private/grants` takes it):

  begin      queued as one writer job; answered once it holds the writer
             lock and BEGIN IMMEDIATE, within the busy timeout `Store` has
  query      every read `Store` (and what it calls) makes inside the
             transaction goes there, so it sees its own appends
  entries / act / delivery / erase / catch_up
             the rows exactly as `Store` builds them; the writer reads the
             chain head, hashes, and keeps `ref_index`, byte for byte
  commit / rollback

Nothing falls back. With the setting on, the local connection is opened
`query_only`, and a door that can't be reached is a failed write
(`WriteDoorUnavailable`), never a second writer. A commit whose answer was lost
is CONFIRMED before anything is said: wait for `.mentis.writer.lock` (so no
writer job is still running), then look for the transaction's first row. It
is there, and the write stands, or it isn't, and the write failed: never
"maybe".
"""

from __future__ import annotations

import json
import os
import socket
import sqlite3
import struct
import threading
import time

ENV = "MENTIS_WRITE_DOOR"
AT_ENV = "MENTIS_WRITE_DOOR_AT"
SECRET_ENV = "MENTIS_BOOT_SECRET"
PATH = "/private/write"
#: how long a lost commit's answer is waited for, as the writer lock
CONFIRM_S = 60.0
#: the boot secret, once the server has taken it out of the environment
#: (`mentis.web.serve`); else `MENTIS_BOOT_SECRET`
SECRET = None
#: `Store`'s own `busy_timeout`: a begin that can't get the writer in this long
#: is "database is locked", as BEGIN IMMEDIATE would have said
BUSY_MS = 5000


def enabled() -> bool:
    return os.environ.get(ENV, "") == "rust"


#: Brains this process has to itself (`brainlock.exclusive`, an exchange
#: apply): nothing else has them open, so no front either, and a Store opened
#: on one of them writes locally. Still one writer: it is the only one there.
_ALONE: set = set()


def _key(root) -> str:
    return os.path.normcase(os.path.realpath(str(root)))


def mark_alone(root) -> None:
    _ALONE.add(_key(root))


def leave_alone(root) -> None:
    _ALONE.discard(_key(root))


def through_door(root) -> bool:
    """Whether a Store opened on `root` now writes through the door. Not
    under the owner's ledger override (`erasure.ledger_unchecked`: check
    --repair, reapply): such a Brain is refused by every server, the front's
    writer included, so nothing else writes it while the owner repairs it."""
    from mentis.spine import erasure as _er
    if getattr(_er._UNCHECKED, "on", False):
        return False
    return enabled() and _key(root) not in _ALONE


class WriteDoorUnavailable(sqlite3.OperationalError):
    """The write door could not carry this write: unreachable, restarting, or
    the transaction ended under it. Nothing of the write was committed."""


class _Row(tuple):
    """A row as `sqlite3.Row` answers it: by position and by column name."""

    def __new__(cls, values, names, index):
        row = super().__new__(cls, values)
        row._names, row._index = names, index
        return row

    def __getitem__(self, key):
        if isinstance(key, str):
            return tuple.__getitem__(self, self._index[key.lower()])
        return tuple.__getitem__(self, key)

    def keys(self):
        return list(self._names)


class _Result:
    """What `execute` answers for a read made through the door."""

    rowcount = -1
    lastrowid = None

    def __init__(self, columns, rows):
        index = {c.lower(): i for i, c in enumerate(columns)}
        self.description = tuple((c, None, None, None, None, None, None)
                                 for c in columns)
        self._rows = [_Row([_value(v) for v in r], columns, index) for r in rows]
        self._at = 0

    def fetchone(self):
        if self._at >= len(self._rows):
            return None
        self._at += 1
        return self._rows[self._at - 1]

    def fetchall(self):
        rest, self._at = self._rows[self._at:], len(self._rows)
        return rest

    def fetchmany(self, size=1):
        got = self._rows[self._at:self._at + size]
        self._at += len(got)
        return got

    def __iter__(self):
        while (row := self.fetchone()) is not None:
            yield row

    def close(self):
        pass


def _value(v):
    if isinstance(v, dict) and set(v) == {"$blob"}:
        return bytes.fromhex(v["$blob"])
    return v


def _param(v):
    if v is None or isinstance(v, (int, float, str)):
        return int(v) if isinstance(v, bool) else v
    raise sqlite3.InterfaceError(
        f"the write door carries no parameter of type {type(v).__name__}")


class Conn:
    """`Store._conn` in door mode: the local connection (query_only), except
    that a statement made on the writing thread inside an open transaction
    goes through that transaction's door."""

    def __init__(self, store, real):
        self.__dict__["_store"] = store
        self.__dict__["_real"] = real

    def _leased(self):
        s = self._store
        return (s._lease is not None
                and s._writer == threading.get_ident())

    @property
    def in_transaction(self):
        return self._store._lease is not None or self._real.in_transaction

    def execute(self, sql, params=()):
        if not self._leased():
            return self._real.execute(sql, params)
        if isinstance(params, dict):
            raise sqlite3.InterfaceError(
                "the write door carries positional parameters only")
        return self._store._lease.query(sql, [_param(p) for p in params])

    def executemany(self, sql, rows):
        if not self._leased():
            return self._real.executemany(sql, rows)
        raise sqlite3.OperationalError(
            "a write inside a door transaction goes through Store's appends")

    def __getattr__(self, name):
        return getattr(self._real, name)

    def __setattr__(self, name, value):
        setattr(self._real, name, value)


def _raise(error: dict, store=None):
    kind = error.get("kind")
    message = error.get("message") or kind or "the write door refused"
    if kind == "integrity":
        raise sqlite3.IntegrityError(message)
    if kind == "busy":
        raise sqlite3.OperationalError("database is locked")
    if kind == "operational":
        raise sqlite3.OperationalError(message)
    if kind == "not_writable":
        from mentis.conversation.erasure import ConversationNotWritable
        raise ConversationNotWritable(error.get("refusal") or {"error": message})
    if kind == "deletions":
        if store is not None:
            store.ledger_gate = True
            store._gated()            # raises BrainNotWritable in its own words
        from mentis.spine.migrations import BrainReadOnly
        raise BrainReadOnly(message)
    if kind == "erasure":
        raise LookupError(message)
    raise WriteDoorUnavailable(f"the write door: {message}")


class Lease:
    """One transaction of the front's writer, on its store's connection."""

    def __init__(self, store, sock, buffer):
        self.store, self.sock, self.buffer = store, sock, buffer
        self.first_id = None
        self.broken = False

    def _keep(self):
        """The transaction is over and the connection still good: the store's
        next transaction uses it (one connection per store, not per write)."""
        self.broken = True
        self.store._door_link = (self.sock, self.buffer)

    # -- the frames ---------------------------------------------------------

    def _send(self, op: dict) -> dict:
        if self.broken:
            raise WriteDoorUnavailable("the write door's transaction has ended")
        data = json.dumps(op, ensure_ascii=False).encode("utf-8")
        try:
            self.sock.sendall(struct.pack(">I", len(data)) + data)
            return json.loads(self._read(self._read_len()).decode("utf-8"))
        except (OSError, ValueError, struct.error) as e:
            self.broken = True
            raise WriteDoorUnavailable(
                f"the write door's connection ended: {e}") from None

    def _read(self, n: int) -> bytes:
        while len(self.buffer) < n:
            got = self.sock.recv(1 << 16)
            if not got:
                raise OSError("the front closed the connection")
            self.buffer += got
        out, self.buffer = self.buffer[:n], self.buffer[n:]
        return out

    def _read_len(self) -> int:
        return struct.unpack(">I", self._read(4))[0]

    def _call(self, op: dict) -> dict:
        got = self._send(op)
        if "error" in got:
            _raise(got["error"], self.store)
        return got

    # -- what Store asks ----------------------------------------------------

    def query(self, sql, params):
        got = self._call({"op": "query", "sql": sql, "params": params})
        return _Result(got["columns"], got["rows"])

    def _appended(self, got, ids):
        if self.first_id is None and ids:
            self.first_id = ids[0]
        return got["appended"]

    def entries(self, flats, guard=False):
        return self._appended(
            self._call({"op": "entries", "rows": flats, "guard": guard}),
            [("entry", f["id"]) for f in flats])

    def act(self, row, guard=False):
        return self._appended(self._call({"op": "act", "row": row, "guard": guard}),
                              [("operational", row["id"])])[0]

    def delivery(self, row, guard=False):
        return self._appended(
            self._call({"op": "delivery", "row": row, "guard": guard}),
            [("delivery", row["id"])])[0]

    def erase(self, deletion, targets, guard=False):
        got = self._call({"op": "erase", "deletion": deletion, "guard": guard,
                          "targets": [list(t) for t in targets]})
        if self.first_id is None:
            self.first_id = ("operational", deletion["id"])
        return got

    def catch_up(self):
        return self._call({"op": "catch_up"})

    def rebuild_index(self):
        return self._call({"op": "rebuild_index"})

    def commit(self):
        try:
            got = self._send({"op": "commit"})
        except WriteDoorUnavailable:
            self._close()
            if self._confirm():
                return
            raise
        if "error" in got:
            self._close()
            _raise(got["error"], self.store)
        self._keep()

    def rollback(self):
        try:
            if not self.broken:
                got = self._send({"op": "rollback"})
                if "rolled_back" in got:
                    self._keep()
                    return
        except WriteDoorUnavailable:
            pass
        self._close()

    def _close(self):
        self.broken = True
        try:
            self.sock.close()
        except OSError:
            pass

    def _confirm(self) -> bool:
        """The commit's answer was lost: did it commit? Once no writer job is
        running (the writer lock is free), the transaction's first row says."""
        if self.first_id is None:
            return False
        from mentis.spine import brainlock
        until = time.monotonic() + CONFIRM_S
        while True:
            held = brainlock._take(self.store.root, brainlock.WRITER_LOCK,
                                   shared=False)
            if held is not None:
                held.release()
                break
            if time.monotonic() > until:
                raise WriteDoorUnavailable(
                    "the write door lost a commit's answer and its writer "
                    "did not finish in time; whether it committed is not known")
            time.sleep(0.005)
        table, rid = self.first_id
        c = sqlite3.connect(f"file:{self.store.path}?mode=ro", uri=True)
        try:
            return c.execute(f"SELECT 1 FROM {table} WHERE id = ?",
                             (rid,)).fetchone() is not None
        finally:
            c.close()


#: tests only: `root -> "host:port"` of the front serving that Brain's door
#: (`tests/m2_door_plugin.py`); a server reads `MENTIS_WRITE_DOOR_AT`
ADDRESS_FOR = None


def _address(store=None) -> tuple[str, int]:
    at = os.environ.get(AT_ENV, "")
    if ADDRESS_FOR is not None and store is not None:
        at = ADDRESS_FOR(store.root)
    elif at.startswith("@") and store is not None:
        # `@<file>`: a JSON map of Brain directory to front, one front per Brain
        # (tests/m2_door_plugin.py, for the processes a test starts)
        try:
            with open(at[1:], encoding="utf-8") as fh:
                at = json.load(fh).get(_key(store.root), "")
        except (OSError, ValueError):
            at = ""
    host, _, port = at.rpartition("//")[2].rstrip("/").rpartition(":")
    if not host or not port.isdigit():
        raise WriteDoorUnavailable(
            f"{ENV}=rust but {AT_ENV} names no front ({at!r})")
    return host.strip("[]"), int(port)


def backup(store, path) -> dict:
    """`Store.snapshot` through the door: the front's writer copies the database in steps
    from its own connection. Answers what it did; raises as a failed write would."""
    host, port = _address(store)
    secret = SECRET or os.environ.get(SECRET_ENV, "")
    body = json.dumps({"backup": {"path": os.path.abspath(str(path)),
                                  "corpus_id": store.corpus_id}}).encode("utf-8")
    import http.client
    try:
        c = http.client.HTTPConnection(host, port, timeout=3600)
        c.request("POST", PATH, body=body,
                  headers={"X-Mentis-Boot-Secret": secret,
                           "Content-Type": "application/json"})
        r = c.getresponse()
        status, got = r.status, json.loads(r.read().decode("utf-8") or "{}")
        c.close()
    except (OSError, ValueError) as e:
        raise WriteDoorUnavailable(f"the write door is unreachable: {e}") from None
    if status != 200:
        raise WriteDoorUnavailable(f"the write door answered {status}")
    if "error" in got:
        _raise(got["error"], store)
    return got["backup"]


def begin(store, wait_ms: int = BUSY_MS) -> Lease:
    kept = getattr(store, "_door_link", None)
    store._door_link = None
    if kept is not None:
        try:
            return _begin_on(store, wait_ms, *kept)
        except WriteDoorUnavailable:
            # A KEPT CONNECTION THAT HAS GONE (the front restarted, or closed it
            # idle) is tried once afresh: a begin on a dead connection began
            # nothing, and one whose connection died after it began rolls back
            pass
    return _begin_on(store, wait_ms, None, b"")


def _begin_on(store, wait_ms, sock, buffer) -> Lease:
    host, port = _address(store)
    secret = SECRET or os.environ.get(SECRET_ENV, "")
    # THE BRAIN IS NAMED: a front serving another Brain refuses the transaction
    body = json.dumps({"begin": {"wait_ms": wait_ms,
                                 "corpus_id": store.corpus_id}}).encode("utf-8")
    head = (f"POST {PATH} HTTP/1.1\r\nHost: {host}:{port}\r\n"
            f"X-Mentis-Boot-Secret: {secret}\r\n"
            "Content-Type: application/json\r\n"
            f"Content-Length: {len(body)}\r\n\r\n").encode("ascii")
    try:
        if sock is None:
            sock = socket.create_connection((host, port), timeout=10)
            sock.settimeout(None)
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.sendall(head + body)
        while b"\r\n\r\n" not in buffer:
            got = sock.recv(1 << 16)
            if not got:
                raise OSError("the front closed the connection")
            buffer += got
        raw, buffer = buffer.split(b"\r\n\r\n", 1)
        lines = raw.decode("latin-1").split("\r\n")
        status = int(lines[0].split()[1])
        length = 0
        for line in lines[1:]:
            name, _, value = line.partition(":")
            if name.strip().lower() == "content-length":
                length = int(value.strip())
        while len(buffer) < length:
            got = sock.recv(1 << 16)
            if not got:
                raise OSError("the front closed the connection")
            buffer += got
        answer, buffer = buffer[:length], buffer[length:]
    except (OSError, ValueError, IndexError) as e:
        if sock is not None:
            sock.close()
        raise WriteDoorUnavailable(f"the write door is unreachable: {e}") from None
    if status != 200:
        sock.close()
        raise WriteDoorUnavailable(
            f"the write door answered {status}: is the front's {ENV} on?")
    got = json.loads(answer.decode("utf-8"))
    if "error" in got:
        sock.close()
        _raise(got["error"], store)
    return Lease(store, sock, buffer)
