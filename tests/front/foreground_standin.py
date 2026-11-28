"""A stand-in for both of the launcher's processes, for `test_launcher_foreground.py`.

Run as the front (`python <brain> ... --upstream ...`, the Brain a directory holding this file as
`__main__.py`) or as Python (`python -m mentis.web ...`, from a `--code` holding it as
`mentis/web/__main__.py`). Each appends what happens to it to `events.jsonl` in
`$MENTIS_STANDIN_DIR`: started, the planned stop (front), SIGTERM (Python). Python also starts a
child of its own, as it starts MARS, so a test can see it go with its group. Standard library only.
"""

from __future__ import annotations

import http.server
import json
import os
import pathlib
import signal
import subprocess
import sys
import threading
import time

HERE = pathlib.Path(os.environ["MENTIS_STANDIN_DIR"])


def event(who: str, what: str, **more) -> None:
    with open(HERE / "events.jsonl", "a", encoding="utf-8") as log:
        log.write(json.dumps({"who": who, "what": what, "pid": os.getpid(), "at": time.time(),
                              **more}) + "\n")


def main() -> None:
    how = json.loads((HERE / "behaviour.json").read_text(encoding="utf-8"))
    is_front = "--upstream" in sys.argv
    who = "front" if is_front else "python"
    args = sys.argv if is_front else sys.argv[1:]
    port = int(args[args.index("--port") + 1])
    host = args[args.index("--host") + 1]
    child = None
    if not is_front:
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)"])
    event(who, "started", child=child.pid if child else None,
          notify_socket=os.environ.get("NOTIFY_SOCKET"),
          unbuffered=os.environ.get("PYTHONUNBUFFERED"))
    if not is_front:
        def on_term(_signal, _frame):
            event(who, "sigterm")
            time.sleep(0.3)
            child.terminate()
            os._exit(0)
        signal.signal(signal.SIGTERM, on_term)
    time.sleep(how.get(f"{who}_delay", 0))

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def answer(self, status: int, body: dict) -> None:
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(data)
            self.close_connection = True

        def do_GET(self):
            if self.path == "/api/server":
                return self.answer(200, {"who": who})
            return self.answer(404, {})

        def do_POST(self):
            if (is_front and self.path == "/private/stop"
                    and self.headers.get("X-Mentis-Boot-Secret") == os.environ.get("MENTIS_BOOT_SECRET")):
                event(who, "stop")
                self.answer(200, {"stopping": True})
                threading.Timer(0.2, os._exit, [0]).start()
                return None
            return self.answer(404, {})

        def log_message(self, *a):
            pass

    server = http.server.ThreadingHTTPServer((host, port), Handler)
    print(f"{who} stand-in on {port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
