"""Mentis's own optional capability host over the canned network of `source_write_stub`."""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import source_write_stub  # noqa: E402

from mentis import capability_host  # noqa: E402

source_write_stub.install()
raise SystemExit(capability_host.main())
