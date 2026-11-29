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
- `source-web-survey`, using the matching Mentis release's mature `web`,
  `rss-atom` and `web-search` connectors and Python's standard library. Python
  is PSF-2.0; the connector code has the same terms as the installed Mentis
  release. The host receives the complete public-network scope, performs the
  existing bounded credential-free HTTPS survey, and returns observations plus
  their custody bytes. It receives no Brain path, declaration, prior record,
  binding, authority or write decision.

Install Python 3.12 and the optional capability-host package matching the
Mentis release, then set `MENTIS_CAPABILITY_HOST` to its invocation. Omitting
it leaves the core and every non-dependent operation available; PDF text and
the optional web Source connectors report unavailable without writing partial
state.
