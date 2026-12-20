# Gateway behaviour

What the gateway does to a request on its way through, what it answers when it refuses, and how to watch it.

## Traffic handling

A client application sends an ordinary HTTP request. Everything that usually surrounds calling a third-party API — caching, respecting the provider's rate limit, backing off, surviving a blip — is done by Janus and configured per provider, so no client has to implement it and no two clients implement it differently.

Every request is answered with headers stating what was done, so the behaviour is observable rather than magical.

| Header | Meaning |
|---|---|
| `X-Janus-Cache` | `HIT`, `MISS`, `REVALIDATED`, `STALE`, `COALESCED`, or `BYPASS` |
| `X-Janus-Identity` | `app` or `account`: whom the call spoke for |
| `Age` | seconds since the served response was fetched |
| `X-Janus-RateLimit-Limit` / `-Remaining` / `-Reset` | the calling application's own allowance, when one is set |
| `X-Janus-Upstream-Attempts` | present when Janus retried |
| `X-Janus-Transform` | what a response was restated from, or why it was not |
| `X-Janus-GraphQL-Errors` | how many errors a GraphQL answer carried, which its `200` does not say |
| `Retry-After` | always present on a 429 |

**Reuse.** Enabled per provider, on by default. Janus obeys the upstream's `Cache-Control`, `Expires`, `ETag`, and `Vary`; a provider that states nothing is only cached if you give it a default freshness. `GET` and `HEAD` only. A stale entry with a validator is revalidated conditionally, so an unchanged resource costs a 304 rather than a body. A successful write invalidates that resource and everything under it. A caller can opt out per request with `Cache-Control: no-cache` or `no-store`. A served hit reads no credential: the secret never leaves OpenBao.

**Two identities, one API.** A provider publishes one API and issues one client id, and that one client obtains two different tokens: one speaking for the application, one speaking for a person who agreed at the provider's own site. Spotify calls them the catalogue and somebody's playlists. Both live under a single registered destination — its auth type says how the application presents itself, and an optional account connection says where a person goes to agree.

Nothing in a URL says which of the two an endpoint wants. **So say it: `X-Janus-Identity: app` or `account`, on every call to a destination that has both.** The header never reaches the upstream, the response repeats what was used, and the call behaves the same the first time as the thousandth. Asking for `account` when nobody has connected one is refused with `connection_not_authorised` rather than being quietly downgraded, which is the answer a caller can act on. Asking for it where the grant does not admit that identity is refused with `identity_not_granted`, which is the opposite repair: an account is connected, and what has to change is what this application may do with it.

Leaving it off works, and is a recovery rather than the way in. Janus presents the application first, because its answers are the ones that can be shared between every caller. When an endpoint answers `401` or `403`, the held token is dropped and the same identity asks once more, because a token that merely expired is refused exactly like the wrong identity is, and only then is the connected account replayed. If that succeeds, the endpoint is remembered and every later call goes out right the first time. Two refusals mean the credential is refused, so the caller receives the first answer and nothing is learned.

That recovery costs a round trip against the provider's own quota, and it does not always happen. A request that could already have taken effect is never sent twice: a `401` refuses a request before it is acted on, whatever the method, but a `403` means understood and refused, which an API may say after acting on part of a write. So a `403` is only replayed for the methods HTTP already calls idempotent. A `POST` or `PATCH` that meets one is handed back as it came, with the reason in the journal, and pinning the header is what fixes it.

What is remembered is the endpoint's shape, not the path: `/playlists/3cEYpjA9oz9GiPac` is learned once for every playlist. It lives in memory, per instance, so a restart costs one replay per endpoint. Stored responses are addressed by identity, so an answer fetched for one person is never served to a call made as the application.

**Rate limiting**, in three independent layers:

- *Per client address*, protecting Janus itself. Applied before authentication, so it also covers callers with no valid key at all, and in force whether or not any policy has been configured. This is the only one an unauthenticated flood ever reaches.
- *Per provider*, all callers combined, protecting the upstream's quota. A call that would exceed it waits briefly (up to `JANUS_THROTTLE_MAX_WAIT_MILLIS`) rather than failing, and is answered 429 with `Retry-After` only if the allowance is still unavailable.
- *Per grant*, protecting one application's share. This one is never waited out: exceeding it is answered 429 immediately, because a quota that cannot be felt is not a quota.

All three are continuously refilled token buckets, so an allowance cannot be spent twice across a window boundary. A burst of 0 allows a tenth of the per-minute allowance at once. The per-address buckets are kept apart from the policy buckets, so a flood from many sources cannot evict the ceilings that protect the upstreams.

**Failure absorption.** Idempotent requests (`GET`, `HEAD`, `PUT`, `DELETE`) are retried on 429, 502, 503, 504, and transport failures, with jittered exponential backoff. `POST` and `PATCH` are never retried. If a provider answers 429 or 503 with a `Retry-After` longer than a retry could absorb, Janus stops calling it entirely for that period rather than letting every caller discover the ban in turn. While a provider is failing or paused, a stale stored response answers instead of an error, within its `stale-if-error` window. Identical concurrent reads are collapsed into a single upstream call.

**One format.** Enabled per provider, off by default. With it set, a response that arrives as XML, form-encoded, or newline-delimited JSON reaches the caller as JSON — which is what makes a self-hosted deployment's most useful APIs callable the same way as everything else. Plex answers in XML, so do Newznab indexers, podcast feeds, and every SOAP endpoint still running; without this each client service carries a parser for a format it never chose, and two clients of the same API carry two that disagree.

The setting says only *whether*, never *from what*: the converter is chosen from the response's own `Content-Type`, because an API answering XML on one route and JSON on another is ordinary rather than exceptional. JSON passes through untouched, and so does anything no converter claims.

**A conversion is never a way for a request to fail.** A body that is not what its `Content-Type` announced, one over `JANUS_MAX_TRANSFORM_BYTES`, or one that arrived compressed is returned exactly as the upstream sent it, with the reason in `X-Janus-Transform`. A caller that receives XML where it expected JSON has a header saying why; a 502 would be a failure Janus invented and the upstream never had.

Two things follow from the mapping. XML carries no types, so every value stays a string — inferring them would turn the identifier `"0123"` into `123`. And XML cannot say "this is a list", so an element seen once is indistinguishable from a list of one: a library holding one section would return an object where the same library holding two returns an array, and the client breaks on the day a section is added. Declare those elements on the provider — `Directory` applies wherever it appears, `MediaContainer.Directory` at that one place — and they are arrays whatever the data does. A caller can have the original for one request with `Accept: application/xml`, which is also why a normalised response carries `Vary: Accept`. It carries no `ETag`: the upstream issued that for the document it sent, and Janus goes on using it against the upstream rather than handing a caller a validator for a representation it never received.

**GraphQL.** A GraphQL API is one address and one method, so everything above that is decided from the method would read a query that lists repositories and a mutation that deletes one as the same `POST`. Declare the endpoint on the provider (`graphqlPath`, usually `/graphql`) and Janus reads every operation sent there before deciding anything: the kind of operation, the root fields it selects, how deeply it nests and how many fields it aliases. It never executes the document and never needs the schema; the parser is Janus's own, keeps only operations, fragments and selections, and is bounded the way graphql-java's was — 1 MiB of document, 15,000 tokens, a rule depth of 500 — so a hostile document costs less to refuse than to read.

What that buys, with no change to the calling service:

- A **query** is treated as the read it is, however it travels. It is stored and reused (the body is part of the address, since every query shares the path), identical concurrent queries collapse into one upstream call, and a momentary failure is retried. A **mutation** is none of those, and a successful one drops every stored query at that endpoint for its credential, because what it changed cannot be told from the path.
- An answer that carries `errors` is relayed as it came, counted in `X-Janus-GraphQL-Errors`, and never stored: a GraphQL server answers `200` to what it could not run, and storing that would share one caller's failure with everybody.
- A query answered with no data and nothing but `UNAUTHENTICATED` or `FORBIDDEN` errors is read as the `401` or `403` it means, so the identity recovery below applies to it. What is remembered about an endpoint's identity is remembered per operation shape (kind and root fields), not for the whole endpoint.
- **Batches** (a JSON array) are read operation by operation: they only read if every operation reads, and they write if any one does.
- **Persisted queries** (APQ) are verified: a hash sent with its document is checked against it and remembered; a hash alone that Janus does not know is answered `PersistedQueryNotFound`, which makes every APQ client send the document. Where nothing depends on reading the document (no GraphQL ceiling on the grant, no limit on the destination) an unknown hash, or a trusted document sent by its id, is forwarded unread and treated as a write.
- **Limits** are set per destination: maximum depth and maximum aliases, refused with `graphql_too_complex` before the credential is read. A batch is capped by `JANUS_GRAPHQL_MAX_BATCH`.
- **Subscriptions** are relayed as they happen. Over HTTP, a subscription, or any operation sent with `Accept: text/event-stream` or `multipart/mixed`, is streamed line by line (each line scrubbed of the credential) rather than buffered. Over WebSocket, both `graphql-transport-ws` and the older `graphql-ws` are spoken on the same path: the handshake is authorised like a request, each `subscribe` is then read and checked against the grant like one, and a refused operation is answered with the protocol's own `error` message carrying the same `code`, while the socket stays open for the others. A browser, which cannot set a header on a WebSocket, passes its bearer token as the subprotocol `janus.bearer.<token>`; only a token may travel that way, never the API key. Every open stream is counted against `JANUS_GRAPHQL_MAX_STREAMS_PER_APPLICATION`, and closed the moment the grant, application or credential that admitted it changes.

A **grant** on a GraphQL API can say which kinds of operation and which root fields it admits. At the endpoint, the operation types replace the methods, so a read-only grant is simply one that admits queries. A grant that narrows GraphQL also refuses a GraphQL document sent to any other path (`graphql_outside_endpoint`), since the upstream would execute it there without Janus having read it. The endpoint is matched without regard to case or a trailing slash, as the servers GraphQL runs on match it.

Policy is set on the provider (reuse, default TTL, JSON normalisation, rate limit, burst) and on the grant (the application's own limit and burst, and optionally the path prefix and methods it may use). `GET /api/admin/gateway/traffic` reports what is held, how often it spared a call, and which providers are paused; `DELETE /api/admin/providers/{id}/cache` and `DELETE /api/admin/gateway/cache` drop stored responses when data changed upstream without Janus having changed it.

Revoking access does not require deleting a record. Clearing **Active** on an application, credential, or grant stops gateway calls immediately while preserving the audit trail, and rotating an application key invalidates the previous one at once.

## Errors

Everything Janus refuses is `application/problem+json`, in one shape, whichever layer refused it:

```json
{
  "type": "about:blank",
  "title": "Forbidden",
  "status": 403,
  "code": "grant_missing",
  "detail": "No active grant for this provider",
  "correlationId": "0f3c…",
  "timestamp": "2026-08-14T09:12:44Z"
}
```

**Read `code`, not `detail`.** `detail` is prose written for whoever is looking at it and may be reworded at any time; `code` is stable, and no two refusals a caller must handle differently share one. Validation failures add an `errors` member naming each field. `correlationId` is also returned as `X-Janus-Correlation-Id` on every response, and is the identifier the audit record was written under — quote it and the call can be found.

**`X-Janus-Error` repeats `code` as a header, and is how you tell a refusal from Janus apart from one the upstream API made.** An upstream's own `401` or `403` is relayed byte for byte and carries no such header; a `401` from Janus always does.

| `code` | Status | What it means |
|---|---|---|
| `authentication_required` | 401 | No usable application credential was presented |
| `authentication_throttled` | 429 | Too many failed attempts from this client; obey `Retry-After` |
| `delegation_ended` | 403 | Console only. The request acted for another account whose delegation no longer stands (revoked, left, owner disabled); a session is returned to its own workspace |
| `delegation_insufficient` | 403 | Console only. The delegation this request acts under does not reach this far: a viewer writing, an editor deleting |
| `provider_unavailable` | 404 | No enabled provider under that slug — unknown and disabled are deliberately the same answer |
| `grant_missing` | 403 | This application has no active grant for that provider |
| `credential_disabled` | 403 | The grant exists; the credential behind it was switched off |
| `credential_not_provided` | 403 | The credential was requested (by an assistant, over MCP) and its owner has not typed its value or connected their account yet. Decided before OpenBao is read; nothing is sent upstream |
| `path_not_granted` / `method_not_granted` | 403 | The grant admits only part of this API, and this path or method is outside it |
| `identity_not_granted` | 403 | The call asked to speak for the connected account, and the grant does not admit that identity |
| `graphql_invalid` | 400 | A GraphQL endpoint received a document Janus cannot read: a syntax error, several operations and no `operationName`, or a mutation sent as `GET` (answered `405`) |
| `graphql_too_complex` | 400 | Deeper, more aliased, or a larger batch than the destination or the deployment accepts |
| `graphql_operation_not_granted` / `graphql_field_not_granted` | 403 | The grant admits only some operation types or root fields, and this operation is outside them |
| `graphql_outside_endpoint` | 403 | A grant that narrows GraphQL was used to send a GraphQL document to another path |
| `rate_limit_client` / `rate_limit_grant` / `rate_limit_provider` | 429 | Which of the three allowances was hit — your own, or one shared with every other caller |
| `provider_cooldown` | 429 | The provider asked for a pause and Janus is honouring it for everyone |
| `stream_limit` | 429 | This application already holds as many open subscriptions as the deployment allows; close one |
| `path_ambiguous` / `path_invalid` | 400 | The request path is not one that can be routed unambiguously |
| `payload_too_large` | 413 | Over `JANUS_MAX_REQUEST_BYTES` |
| `provider_misconfigured` | 502 | The registered base URL no longer satisfies this deployment's address rules; `detail` says which one |
| `destination_blocked` | 502 | The hostname resolved to an address the gateway may not reach |
| `token_exchange_failed` | 502 | Janus could not obtain the token this credential needs, so nothing was sent |
| `upstream_unreachable` | 502 | DNS, connection, or TLS failed; `detail` says which |
| `upstream_timeout` | 504 | The provider accepted the connection and did not answer in time |
| `internal_error` | 500 | A fault inside Janus. Never the provider's, and always logged with its stack under the same `correlationId` |

The distinction between the last three is the point: a timeout is worth retrying, an unreachable host usually is not, and a 500 is ours. All three used to be one 502 saying `Upstream request failed`.

The token endpoint is the one exception to the shape. `POST /oauth/token` answers RFC 6749 `{"error", "error_description"}`, because that is what every OAuth client already parses; it carries `Retry-After` when it is throttled.

## Observability

Four surfaces, for four different questions.

- `GET /actuator/health` is open, for orchestrator probes, and says nothing beyond up or down.
- `POST /api/admin/providers/{id}/ping` asks one registered API whether it is still there. A `HEAD` of its base URL, no credential presented and no path appended, sent through the gateway's own client so the same address rules apply, with its own short deadline. Whatever comes back — including `401` or `404` — counts as reachable: what this separates is a destination that cannot be talked to at all (a name that stopped resolving, an expired certificate, a host that stopped listening) from one that is answering and refusing, which is diagnosed on the credential instead. Administrators only, since the catalogue entry is theirs and the probe leaves the deployment.
- `GET /actuator/metrics/janus.gateway.requests` requires a super administrator and answers in the Actuator format the Java service used: a timer tagged by provider slug, outcome, cache result, status and GraphQL operation kind, narrowed with `?tag=name:value`. The request path is deliberately never a tag: one time series per URL is how a metrics backend is brought down, and per-path detail is what the audit log is for. The slug is only tagged once a provider was actually resolved, so an unknown destination cannot mint series either.
- The audit stream answers what happened to one request. Every response carries `X-Janus-Correlation-Id`, the same identifier appears in the application logs, and the console can filter the log by outcome, by kind (proxied calls or changes), by service, by API and by text. A proxied call is journalled with how long it took.

Gateway audit events are written off the request path by a bounded single writer that inserts them in batches (up to 256 rows per statement, or whatever arrived within 20 ms). When the queue is full the call waits for room rather than dropping the event, and shutdown drains the queue, so a proxied call does not pay for an insert before it can answer and no event is lost to a normal stop.

### How long any of it is kept

Everything Janus accumulates on its own expires on its own, so a deployment left running does not become a disk problem.

The journal is the only one of them large enough to matter, and it ages in two halves.

**Traffic** is everything written once per attempt at the door: a proxied call, and any request refused before it got in — a bad API key, bad console credentials, a bad client secret at the token endpoint. Its volume is decided by whoever is knocking rather than by anything you configure, which is why the refusals age here rather than with the security records: thirty days of rejected attempts is a forensic window, a year of them is a scripted flood choosing your disk budget. Kept **30 days**, a little wider than the month the console offers without asking for exact dates.

**Everything else** — a credential created, a grant changed, a consent given or withdrawn, a sign-in that succeeded, a refresh token replayed — arrives a handful of times a day and is what somebody comes back to much later. Kept **a year**, for a fraction of the space.

A nightly pass removes what has aged out, in bounded batches so it never holds locks on the table the gateway is still writing to, and it removes by age and by nothing else: a trim that could choose which events disappear would not be housekeeping. Set either age to `0` to keep that half forever, for a deployment that ships the journal to a SIEM instead.

The rest looks after itself already: abandoned consent screens are swept every fifteen minutes, expired refresh tokens hourly, queued vault deletions every minute, and expiry announcements are withdrawn as soon as the dates stop supporting them. Container output is capped by the compose files at 10 MB across 3 files per service — Docker's `json-file` driver otherwise keeps every line ever written, which on a long-lived host fills a disk before the database does.
