"""Python's server behind a front, as `tests/native_grant_handover.rs` needs it: the real
handler over the test's Brain, holding the boot secret, on a port it prints."""

from __future__ import annotations

import sys
from http.server import ThreadingHTTPServer

from mentis.web import _Handler, _State


def main(root: str, secret: str) -> None:
    state = _State(root)
    handler = type("H", (_Handler,), {"state": state, "boot_secret": secret})
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    print(server.server_address[1], flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
