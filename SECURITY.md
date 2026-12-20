# Security

Janus exists to hold third-party credentials that client applications must never see. This document
states what it defends against, what it does not, and what the review of the first milestone found.

## Threat model

**Assets.** The external credentials in OpenBao, the application API keys, and the authorization
graph (which application may call which provider with which credential).

**Adversaries considered.**

1. *A client application*, holding a valid API key, trying to reach a provider it was not granted,
   another environment, or the credential itself.
2. *An unauthenticated caller* on the network, trying to guess an API key or the console password.
3. *A hostile or compromised upstream*, trying to echo the credential back to the caller, set a
   cookie in the caller's context, or redirect Janus somewhere it is not allowed to go.
4. *A caller trying to use Janus as an SSRF pivot* into the private network Janus itself sits in.

5. *A signed-in console account of any role*, trying to reach another account's registry, or to use a
   field it controls to reach a surface outside the console — a log line, a mail header, a metric.

6. *A prompt-injected assistant*: an AI assistant connected over MCP, acting as a signed-in person
   with their role, that has read something written by somebody else (a README, an issue, a web page,
   an upstream's answer) and now follows its instructions. It holds a valid bearer, so it can do
   whatever the person can do over MCP; what it must never get is a secret, and what it must not do
   alone is anything that hands a key to somebody, or redirects a stored credential, or widens access
   faster than a person would notice.

**Explicitly out of scope for this milestone.** An adversary with shell access on the host or the
database, a super administrator acting against their own deployment, and side channels against the
process's memory.

## Controls

| Boundary | Control |
|---|---|
| Console authentication | Named accounts, session cookie for a browser and HTTP Basic for a script, BCrypt cost 12, throttled, audited. CSRF on, skipped only where an `Authorization` header makes forgery impossible. Production refuses to start on a weak or placeholder bootstrap password. |
| Registry separation | Every console query is scoped to the caller's own account, through a single owner filter on the signed-in identity that fails closed. No role widens it: administration governs who may sign in, never whose records may be read. |
| Gateway authentication | 256-bit key, BCrypt hash at rest, verified once then cached for five minutes, invalidated on any change. Unknown identifiers pay the same hash comparison, so timing discloses nothing. A bearer token from `/oauth/token` is the same statement by another door — opaque, held in memory, revoked the moment what it stood for stops being true. A service belongs to an account, and is refused while that account is disabled: by key, by client credentials and by refresh, its bearer tokens and open streams dropped the moment the account changes, because disabling is how a departed or compromised person's access ends and their services were otherwise the part of it that kept working. |
| Authorization | A grant binds one application to one provider and one credential, and is decided before OpenBao is read. It admits the caller to the whole API rather than to a subset of its paths: the API's own authorization for the credential Janus presents is what limits reach, and a second copy of that answer here could only go stale. A grant may still narrow itself where that answer cannot be had — a path prefix and a set of methods, for the keys no upstream can scope — and may refuse the connected account's identity, so reaching a person's own data is a decision an operator takes rather than a header any caller can write. |
| Destination control | Callers name a provider slug, never a URL. HTTPS only, no user info, query, or fragment. Private, loopback, link-local, CGNAT, benchmark, multicast, reserved, and the IPv6 transition ranges are refused — at registration and again at connection time. Redirects are never followed. One exception exists for self-hosted deployments and is off unless configured: a single catalogue entry declared as living on the local network, which for that entry alone admits the site-local, CGNAT, and unique-local ranges and may be plain HTTP, since no authority issues a certificate for an address one network resolves. Loopback, link-local, and the unspecified address stay refused there too, so the exception reaches somebody's LAN and never Janus, OpenBao, or a cloud metadata service. |
| Request hygiene | Ambiguous URIs refused before routing, by the first layer that reads the path, so no later one can read it differently. Encoded separators refused. Hop-by-hop and inbound-hop headers stripped outbound; authentication and session headers stripped inbound. The whole `X-Janus-` namespace is reserved in both directions, so neither side can speak in the gateway's voice. |
| Resource limits | Bounded request and response bodies, connect and response timeouts, bounded audit page size, per-client authentication throttling, and a per-address volume ceiling on every surface the backend answers on — gateway, console, and token exchange. |
| Assistants (MCP) | No tool returns a secret, a key, a device code or a token: a credential is *requested* and its value typed by its owner on a console page (`/credentials/<id>/provide`) the assistant can only link to, and a service fetches its own key through device authorization (RFC 8628). Proven by a test that drives every tool and every refusal against a vault of sentinel values, and that fails when a tool is added without being driven. The few things that would let a misled assistant hand out access are decided from records, never from what it says: approving a service's key needs a capability ticked at consent, unticked by default, and only for a service the same connection registered within the day, never keyed, with one enrolment waiting and none approved; an API that holds credentials cannot be moved, renamed, re-scoped or deleted over MCP, decided under the same lock as the change; one connection creates a bounded number of grants a day, and cannot move an existing grant onto another application, API or credential instead; requests and approvals are rate-limited per connection. Each refusal links to the console, where the person decides. |
| Key delivery | A device code is 256 bits, shown once and stored as a SHA-256; the user code (8 of 20 consonants) is stored as a SHA-256, which keeps it out of a casual read of the table but not from whoever holds a dump — 20⁸ candidates are hashed in seconds — and is worth something only beside its owner's console session. A delivery issues a new key as a rotation does, retiring the old one and its tokens, and happens once: the device code presented again is refused and the owner alerted, as are a key delivered, a second enrolment of a keyed service, and two enrolments racing for one service, whose approval is refused until one is denied. An approved enrolment not yet collected counts as racing, and a delivery locks the service and is refused when a key was issued after its approval, so two keys never go out for one decision. |
| Secret cache | A credential's secret read for a proxied call is kept in the gateway's memory for `JANUS_SECRET_CACHE_TTL_SECONDS` (60 s; `0` turns it off), for at most 4096 paths, in a buffer wiped when the entry is evicted, expires or is replaced. It is never logged or printed. Every write or deletion Janus makes — providing or replacing a secret, connecting an account, rotating a refresh token, the deletion queue — drops the path at once, and any credential or API change drops them all. A read already in flight when a path is invalidated does not put the old value back. |
| Observability | Every gateway decision and administrative mutation is audited with a correlation identifier, attributed to the actor, and never contains credential material. |
| Response headers | The binary sets HSTS, `nosniff`, `X-Frame-Options: DENY`, no referrer, a permissions policy, COOP/CORP and the console CSP on every response, its own early refusals included, and the API's stricter `default-src 'none'` CSP on the administration chain. There is no web server in front of it in the image to forget them. |

## What the review found

The two reviews below were made of the first implementation, in Java with Spring Boot, which the Rust
service in `backend/` has since replaced; class, file and framework names are that code's, and
`frontend/nginx.conf` and `security-headers.conf` were the console image's, now gone (the binary
sets those headers itself). They stay because each fix is a
property the replacement was ported to keep, and the reasoning is what a reviewer of the Rust code
needs to check it against. Statements elsewhere in this document describe the Rust service.

Every item below was fixed in this milestone. Severity is stated in terms of this threat model.

### Critical

- **The gateway could not work at all.** Entities exposed public fields while their associations were
  lazy, and the gateway read `grant.credential.enabled` directly off an uninitialised Hibernate proxy.
  That read returns `false` for every grant, so every authorized call was refused as "Credential is
  disabled". The same defect made administrative responses report null names. Entities are now
  encapsulated and the gateway's query fetches what it reads.
- **A BCrypt cost-12 verification ran on every proxied request.** Several hundred milliseconds of CPU
  per call, which is both a latency problem and a cheap denial of service. Verified keys are now
  cached, pinned to the stored hash so a rotated key can never be served from a stale entry.
- **Nothing limited credential guessing** on either the console or the gateway. Both are now
  throttled per client, and every rejection is audited.
- **A placeholder administrator password was accepted in production.** A production profile now
  refuses to start on a known placeholder, a value under 8 characters, one that does not span upper
  case, lower case and digits, or a password equal to the username.

### High

- **DNS rebinding.** The destination was validated when a provider was registered and never again, so
  a name that resolved to a public address at registration could resolve to `127.0.0.1` at call time.
  The address actually being connected to is now checked at connection time.
- **Upstream redirects were not disabled.** A 302 from an upstream would have walked the proxy
  straight out of its own allowlist. Redirects are now refused explicitly.
- **No limit on the inbound body and no outbound timeouts.** One caller could force the process to
  buffer an arbitrary payload, or hold a thread indefinitely against a slow upstream.
- **Authorization was decided on the raw path, and any `%` was rejected.** `/v1/%61dmin` would not
  match a rule written for `/v1/admin` but would still reach it upstream. Rejecting `%` outright also
  broke every legitimate encoded path. Authorization now runs on the decoded path, the request is
  forwarded with its original encoding, and encoded separators are refused so the two forms cannot
  disagree.
- **Layers disagreed about path normalisation.** `//` and `..` were read differently by Tomcat, Spring
  Security, and Spring MVC — the classic shape of a path-confusion bypass. Ambiguous URIs are now
  refused before any of them sees the request.
- **The private address list was incomplete**: carrier-grade NAT, IETF assignments, benchmarking,
  broadcast, IPv4-mapped IPv6, NAT64, and 6to4 all passed. All are now refused.
- **`Content-Length` was forwarded unchanged** after the body had been rewritten by secret redaction,
  producing a response whose framing contradicted its content.
- **The hop-by-hop and inbound-hop header lists were incomplete** (`te`, `trailer`, `expect`, `via`,
  `forwarded`, `x-forwarded-*`, `x-real-ip`), letting a caller shape what the upstream saw about the
  request's origin.
- **`OPTIONS` was answered by Spring MVC** with a route's allowed methods, without consulting the
  grant. It is now refused on the gateway, which no browser calls.
- **An unknown application identifier returned faster than a wrong key**, disclosing which identifiers
  exist. Both paths now cost the same comparison.
- **The pipeline wrote deployed secret files as `0644`** on the host. They are now created under a
  `077` umask and land as `0600`.

### Medium

- Malformed identifiers, unknown enum values, and unparsable JSON produced 500 responses; they are now
  precise 4xx problem responses, and unexpected failures are logged with a correlation identifier and
  answered generically.
- The gateway's error body was assembled by string concatenation; it is now serialised.
- An upstream exception message embeds the upstream response body — which, for a rejected credential,
  often quotes the credential. Only the status is now recorded.
- The console CSP omitted `base-uri`, `form-action`, and `object-src`, and an `add_header` inside an
  nginx `location` silently dropped every header inherited from the `server` block.
- **The pipeline ran no tests.** Images are built with `-DskipTests`, so nothing stood between a
  failing test and a deployment. A verify stage now runs both suites first.
- Deleting a credential destroyed the OpenBao secret before the metadata row was committed; a rollback
  left a live record pointing at a destroyed secret. The secret is now destroyed after commit.
- Updating a grant re-inserted its routes before the replaced ones were deleted, so re-saving an
  unchanged route hit the unique constraint.
- `frontend/` had no `.dockerignore`, so the host's `node_modules` was copied over the one `npm ci`
  had just installed — the image build failed on any host whose platform differed from the image.
- nginx resolved the backend once at startup: it refused to start before the backend existed and
  pinned the address it saw, so a recreated backend stayed unreachable.
- The console could not revoke or rotate anything. An operator facing a leaked key had no option but
  to delete the application and lose its audit trail. Editing, disabling, and key rotation are now
  in the console, and the audit log is paged and filtered server-side rather than truncated at 100
  rows.

## What the second review found

The milestone after the one above added named accounts with their own registries, the token
exchange, and the pipeline deployment behind Traefik. Every item below was found reviewing those and
is fixed.

### High

- **The token endpoint did not exist in production.** Neither reverse proxy routed `/oauth/`: it fell
  through to the SPA fallback and was served as a static file — `index.html` for a `GET`, a `405` for
  the `POST` the exchange actually is. Every deployment therefore had one documented way in that
  never reached the backend. Both configurations now proxy it explicitly, on the console's tighter
  allowance, and the development server proxies it too.
- **HSTS was absent from the deployment that actually runs.** It was declared in
  `deploy/nginx/prod.conf`, which serves the self-hosted Compose file, and nowhere in
  `frontend/nginx.conf`, which is the image the pipeline builds and Traefik fronts. The header moved
  into the shared `security-headers.conf` both include, so it cannot be declared for one path and
  forgotten for the other.
- **The token exchange was capped by nothing.** `ClientRateLimitFilter` metered `/gateway`, `/api`
  and `/actuator`; `/oauth` fell outside all three, and the failure throttle by construction never
  sees a caller whose credentials are correct. A valid key could therefore be exchanged in a loop,
  each turn costing a refresh-token row and an audit row. It is now metered on the console's
  allowance, and counted under `janus.ratelimit.rejected` with a `surface=oauth` tag.

### Medium

- **A hostile upstream could forge the headers Janus states its own decisions in.** `X-Janus-Cache`
  and `X-Janus-Correlation-Id` are always overwritten, but `X-Janus-RateLimit-Limit/-Remaining/-Reset`
  are written only when a quota exists — which is not the default — and `X-Janus-Upstream-Attempts`
  only after a retry. An upstream supplying those itself could tell a caller it had allowance it does
  not have. The whole prefix is now stripped in both directions.
- **Secret redaction covered the body and not the headers.** An API that reflects what it was sent
  into a debug header handed the caller the credential the gateway exists to withhold, and the
  response cache then kept it. Header values are now scrubbed on the same terms as the body, on the
  fresh response and on a revalidated one. Values under eight characters are left alone: a match on
  one proves nothing and rewriting it would corrupt more than it protected.
- **A record's name could inject SMTP headers.** Names are free text and travel into the subject
  line of the expiry mail, which is sent to the platform's own watcher addresses. A `\r\n` in one let
  whoever registered a secret append headers of their own to a message somebody else receives.
  Control characters are now refused on every name, and the subject is flattened to one line on the
  way out for the rows written before that rule existed.

### Low

- **The console's own CSP blocked the console's own script.** `script-src 'self'` carries no
  `unsafe-inline` and no nonce, so the inline theme-painting block in `index.html` never ran in
  production: the flash it exists to prevent happened on every load, and the violation it logged was
  one more thing to learn to ignore. It is a file now, which `'self'` covers.

## Residual risks

These are known, accepted for this milestone, and listed under [Known limitations](docs/deployment.md#known-limitations).

- **Secrets are not wiped from every buffer they pass through.** The gateway's secret cache keeps
  each value in a buffer zeroed when the entry goes, but the copy a request uses travels as an
  ordinary string into the outbound header, signer or token exchange and through the HTTP client,
  and is freed without being overwritten. It lives for one call; a memory dump taken during or soon
  after one can still find it.
- **A secret changed directly in OpenBao**, behind Janus's back, can keep being presented for up to
  `JANUS_SECRET_CACHE_TTL_SECONDS` (60 s by default). Every change made through Janus takes effect at
  once; set the TTL to `0` where an out-of-band rotation must be seen on the next call. The cache does
  not change the kind of exposure a memory dump gives: the process already holds every secret it
  presents while a call is in flight, and now holds recently used ones for up to the TTL.
- **Secret redaction is a safety net, not a boundary.** It catches an upstream that echoes the exact
  credential in a textual, unencoded body or response header. A transformed or compressed echo is not
  caught, and neither is a value under eight characters. The actual boundary is that the caller never
  receives the credential in the first place.
- **The administrator realm has no organization identity.** Accounts are named and attributed
  per person, and each holds its own registry, but they are local: OIDC or SAML, with the joiner and
  leaver flow that comes with it, is the next step. There is no second factor.
- **Issued access tokens, verified keys, throttle counters and rate-limit buckets are per instance.**
  With more than one replica each allowance is divided by the replica count, a failure throttle only
  counts what reached the same instance, and a revocation is enforced elsewhere within five minutes.
  Refresh tokens are in the database and do not have this property. A shared store is required before
  scaling out.
- **OpenBao is reached over plain HTTP on an internal Docker network** and its token is long-lived.
  AppRole or workload identity with automatic renewal is the next step.
- **An assistant granted *enroll* can enrol a service it runs itself.** It registers a service, starts
  the device flow from a process it controls, and approves its own code, and that process holds a key
  — but only for that new service, with no grants beyond the ones it could already create, and the
  owner is told of every delivery, with its address. Anything that already had a key, or that it did
  not register, is a person's to approve. The capability is off unless the person ticked it.
- **An enrolment can be started by anyone who knows an application's identifier**, which is not a
  secret. They cannot complete one without an approval, but they can make approvals fail: two
  enrolments waiting at once are refused as contested. Pending enrolments per service are capped, the
  endpoint is throttled per address, the console shows each requester's address and client, and the
  owner denies the ones they do not recognise. The alerts such a caller can provoke (a keyed service
  asked for again, a code replayed, a contest) are raised once an hour per service, so a flood
  cannot bury the feed; the journal keeps every event.
- **A user code carries about 34 bits** (twenty consonants, eight characters). It is short so a person
  can read it from a log; it is guessable only through the owner's own console session, expires in
  `JANUS_ENROLLMENT_TTL`, and the console shows which service and requester it belongs to before
  approving. Its SHA-256 does not hide it from somebody holding a database dump, who recovers every
  pending code by enumeration. That is accepted: a recovered code expires within the same minutes, and
  approving with it still takes the owner's own signed-in session, which a dump does not give. A keyed
  hash would hide it from a dump alone, at the price of one more secret kept outside the database for
  a value that is dead within minutes.
- **An assistant can still register a look-alike API** at another address, under a slug of its own,
  then request its credential: the person typing the value is the control, and the provide page
  names the API and where it points. It cannot take over an API somebody already relies on: one that
  holds a credential is neither moved, renamed nor deleted over MCP, so the slug services call stays
  where it was.
- **The per-connection rate limits are per instance**, like the other buckets above. The daily grant
  ceiling is in the database and is not.
- **Dependency currency is not automated.** Both lockfiles, and the image, are scanned for advisories
  on every pipeline, which fails only on a critical one; nothing proposes updates, and a disclosure
  against a release nobody rebuilds is seen only when somebody next pushes.

## Rejected for secret-less onboarding

- **OpenBao response wrapping to deliver a key.** A wrap token is a bearer for the key it wraps, so
  whoever carries it to the service — the assistant — holds the key until the service unwraps it.
  Wrapping detects afterwards that somebody else opened it; device authorization never puts anything
  redeemable in the assistant's hands, because the service generates its own request and keeps its
  device code. It also needs no OpenBao policy per application and works for a service that cannot
  reach OpenBao.
- **A pre-authenticated link for typing a secret.** A link that signs somebody in is a bearer too,
  and would pass through the assistant's context. The provide page needs the owner's own console
  session.
- **Letting the assistant approve any enrolment, or re-key.** A re-key replaces a working key; a
  misled assistant doing it would cut a service off or hand its identity to whoever asked. Only a
  first key for a service the same connection created is within reach.
- **Form elicitation for secrets.** MCP's form mode sends what the user types through the client and
  its model; the specification itself reserves sensitive input for URL mode, which is the one used.

## Reporting

Report a suspected vulnerability to the platform team privately, with the correlation identifier of
any affected request. Do not open a public issue.
