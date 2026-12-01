# Optional Source capabilities

The Rust core does not require Python. `MENTIS_CAPABILITY_HOST` may name an
optional command that reads one version-1 JSON request on standard input,
writes one bounded JSON answer on standard output, and exits. The Rust caller
starts one process per request, imposes a 120-second deadline and a 64 MiB
answer limit, and treats an unset, missing, failed, oversized or malformed host
as that capability being unavailable. No resident process or retry loop is
started.

The matching Python 3.12 host package currently provides:

- `pdf-text`, using the pinned `pypdf` extractor. `pypdf` is BSD-3-Clause;
  Python is PSF-2.0. The host receives retained PDF bytes and returns text plus
  a `pdf-page/1` origin map. It receives no path or Brain access.
- `source-web-check`, using the same connectors to check one public-network collection's proposed
  options without fetching anything: the registry's field check, then the connector's own over the
  options in force. It receives the connector, the proposed and the current options, and nothing
  else.
- `source-web-survey`, using the matching Mentis release's mature `web`,
  `rss-atom` and `web-search` connectors and Python's standard library. Python
  is PSF-2.0; the connector code has the same terms as the installed Mentis
  release. The host receives the complete public-network scope, performs the
  existing bounded credential-free HTTPS survey, and returns observations plus
  their custody bytes. It receives no Brain path, declaration, prior record,
  binding, authority or write decision.
- `source-local-survey`, using the matching release's mature `git` and
  `sqlite` connectors. Rust selects the current per-instance binding and
  sends only its absolute machine-local path, checked scope, and bounded
  column/partial-acquisition decisions. The host returns observations and
  custody bytes; it receives no Brain path, binding token, declaration,
  prior record, authority, or write decision. Git additionally requires Git
  2.x (GPL-2.0-only); SQLite uses Python's public-domain standard-library
  SQLite binding.
- `source-git-check`, using the same Git 2.x dependency and one-process boundary to validate a
  proposed local Git binding before Rust changes the per-instance sidecar. It receives the proposed
  repository path, not the Brain or owner credential.

Install Python 3.12 and the optional capability-host package matching the
Mentis release, then set `MENTIS_CAPABILITY_HOST` to its invocation. Omitting
it leaves the core and every non-dependent operation available; PDF text and
the optional web, Git, and SQLite Source connectors report unavailable
without writing partial state.
