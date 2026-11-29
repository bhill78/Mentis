"""AUTHENTICATION PROVIDERS for Mentis (design: evidence/rust-first-2026-11-28/AUTH-PROVIDERS.md).

One boundary. A provider proves WHO A HUMAN IS and yields an external subject
(`providers.ExternalSubject`: provider id + subject). The binding table (`bindings`) maps that to the
one stable Mentis identity (today only the installation's owner). A session (`mentis.owner_auth`)
is then issued to the device the proof came from. A provider never grants authority: what an
owner session may do is asked of the existing model (owner gate, `worker.permitted`, grants), as
before.

Four principal classes, kept apart by credential kind (`principals`):

    human   proves itself to a provider (passphrase [+ TOTP], OIDC); never a stored token
    device  a session the human's proof was given to (`cookie`, `bearer`): owner HTTP operations
    node    an execution node's link token (`node`): opens its node link and nothing else
    agent   a worker or session grant (`/api/worker`, `mentis.worker.permitted`): never a login

Providers here: `local` (the owner's passphrase, optional TOTP) and `oidc:<name>` (authorization
code with PKCE against a configured issuer, off unless configured). Passkeys and LDAP are deferred.
"""
