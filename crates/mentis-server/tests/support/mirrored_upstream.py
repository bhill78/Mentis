"""Python's server behind a front, as `tests/session_leases_front.rs` needs it: the real handler
over the test's Brain, claiming the Brain for this boot and telling the front its grants, as
`mentis.web.serve` does, on a port it prints."""

from __future__ import annotations

import pathlib
import secrets
import sys
from http.server import ThreadingHTTPServer

from mentis import mirror
from mentis.spine import brainlock
from mentis.web import BOOT_SECRET_HEADER, _Handler, _State


def main(root: str, secret: str, front: str) -> None:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    port = server.server_address[1]
    told = mirror.Mirror(str(pathlib.Path(root).resolve()), front, secret, BOOT_SECRET_HEADER)
    lock = brainlock.serve(root, port=port, token=secrets.token_urlsafe(32), boot_id=told.boot_id)
    state = _State(root, answers_at=front)
    state.agents.authority.mirror = told
    server.RequestHandlerClass = type(
        "H", (_Handler,), {"state": state, "boot_secret": secret, "serve_lock": lock})
    print(port, flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main(*sys.argv[1:4])
