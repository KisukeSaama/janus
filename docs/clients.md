# Calling APIs through Janus

How a client service authenticates to Janus, and how Janus authenticates to the upstream API.

## Minimal API flow

Create all records through the console or the administration API. The create-application response is the only response that contains its API key.

The console shows two objects, **Services** (what calls) and **APIs** (what is called), and says the rest in their terms: an API holds its *secret*, a service holds its *key* and the list of APIs it may call (an *access*, the grant of the schema). Its screens are Overview (what needs somebody), Services, APIs, Activity (calls and the administration journal), Settings (Accounts, Delegated access, Assistants, Deployment) and Documentation; "Connect a service" (`/setup`) creates an API, a service and the access between them in one pass. The map is at the end of [DESIGN.md](../DESIGN.md).

The console carries the caller's side of this at `/docs`: what a client service sends, what it may call, what each refusal means, and the same request in cURL, PHP, JavaScript, Python, and Java. Its examples are built from the services and APIs this deployment actually holds, so hand a developer that address rather than a copy of these snippets.

```bash
# Register an application
curl -u kisuke:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' \
  -d '{"name":"orders","description":"Orders service","enabled":true}' \
  http://localhost:8080/api/admin/applications

# Call any path on that API, once a provider, credential and grant exist.
curl -H 'X-Janus-Application-Id: <application-uuid>' \
  -H 'X-Janus-Api-Key: <one-time-key>' \
  http://localhost:8080/gateway/<provider-slug>/<any-path>
```

## Authenticating a client

There are two ways in, and they are the same credential. An application's identifier is its
`client_id` and its API key is its `client_secret`; nothing extra is created or stored.

**The static key**, above: two headers on every request. One line of `curl`, nothing to implement,
and the right choice for a cron job or a script.

**The token exchange**, for everything else — a browser page, a mobile app, anything using an SDK.
It is ordinary OAuth 2.0 `client_credentials` (RFC 6749), so a client library needs to be told the
URL and nothing more.

```bash
# Exchange the key for a short-lived bearer token
curl -X POST http://localhost:8080/oauth/token \
  -d grant_type=client_credentials \
  -d client_id=<application-uuid> \
  -d client_secret=<one-time-key>
# → {"access_token":"jnt_…","token_type":"Bearer","expires_in":900,"refresh_token":"jnr_…"}

# Call the gateway with it
curl -H 'Authorization: Bearer jnt_…' \
  http://localhost:8080/gateway/<provider-slug>/<allowed-path>

# Come back without the secret when it expires
curl -X POST http://localhost:8080/oauth/token \
  -d grant_type=refresh_token -d refresh_token=jnr_…

# Hand a token back (RFC 7009); answers 200 whether or not it existed
curl -X POST http://localhost:8080/oauth/revoke -d token=jnt_…
```

Client credentials may also be presented as HTTP Basic, per RFC 6749 §2.3.1.

Access tokens are opaque, held in memory, and honoured for `JANUS_ACCESS_TOKEN_TTL` (15 minutes). Opaque
rather than signed so that revocation is immediate: disabling an application, rotating its key or
handing it to somebody else stops its tokens on the next call rather than whenever they expire.

Refresh tokens are stored as a SHA-256, live for `JANUS_REFRESH_TOKEN_TTL` (30 days), and **rotate**:
using one retires it and issues a successor. A value presented twice is evidence that it leaked, so
the second attempt is refused and the whole chain is dropped.

**Calling from a browser.** The gateway and the token endpoint answer CORS preflights from any
origin, with credentials off — so a page on another origin cannot make a browser attach the console
session cookie to a gateway call, and the gateway chain reads no session at all. A service may
narrow this by declaring its origins, after which a token presented from anywhere else is refused.
Declaring none is the default and means any: the bearer token is what authorises the call.

Credential strategies, for what Janus presents to the upstream API:

- `NONE`: nothing is stored and nothing is presented — the open APIs. The record still exists,
  because the grant, the allowances, the cache and the journal all hang off it
- `BEARER`: stored value becomes `Authorization: Bearer …`
- `API_KEY_HEADER`: stored value is put in the configured header
- `API_KEY_QUERY`: stored value is appended as the configured query parameter
- `BASIC`: stored value must be `username:password` and is Base64 encoded at request time
- `OAUTH2_CLIENT_CREDENTIALS`: stored value must be `client_id:client_secret`, and is **exchanged**
  rather than sent
- `OAUTH2_AUTHORIZATION_CODE`: the same exchange, for data belonging to a person rather than to the
  application. Stores `client_id:client_secret` and, once somebody has agreed, the refresh token
  their consent produced
- `HMAC_SIGNATURE`: stored value must be `key:secret`, and the secret **signs** each request instead
  of travelling with it

The two exchanged strategies are why a client service does not implement a token clock. Janus posts
to the recorded token endpoint, holds the bearer token it gets back, and renews it a minute before
the provider says it expires. The token is held in memory, per credential, and shared by every
application that credential authorises. A refused exchange is remembered for thirty seconds, so a
wrong client secret does not call the provider once per proxied request. If no token can be obtained
the request is **not** sent: the caller gets `502` and the journal names the token endpoint, never
its response body.

Considered and deliberately absent: an assertion signed with a private key (RFC 7523) and a key split
across two headers. Both belong to enterprise service accounts rather than to public APIs, and each
strategy in the list is one more thing between a reader and the one they need.

```bash
# Spotify, end to end
curl -u kisuke:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' \
  -d '{"name":"Spotify","slug":"spotify","baseUrl":"https://api.spotify.com","enabled":true}' \
  http://localhost:8080/api/admin/providers

curl -u kisuke:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' -d '{
    "name":"spotify-app", "providerId":"<provider-uuid>",
    "authType":"OAUTH2_CLIENT_CREDENTIALS",
    "tokenUrl":"https://accounts.spotify.com/api/token",
    "secret":"<client-id>:<client-secret>",
    "expiresAt":null
  }' http://localhost:8080/api/admin/credentials

# then, from the client service, with a grant on this provider
curl -H 'Authorization: Bearer jnt_…' \
  'http://localhost:8080/gateway/spotify/v1/search?q=miles+davis&type=artist'
```

`expiresAt` on such a credential dates the **client secret**, not the tokens it produces. Access
tokens last minutes, are never persisted, and are renewed without anyone being told; the expiry
announcements are about the thing a human has to go and rotate.

### Connecting somebody's account

`OAUTH2_CLIENT_CREDENTIALS` reads what an API publishes to everyone — the Spotify catalogue. Reading
somebody's playlists is a different grant, and no configuration substitutes for it: the provider only
issues those tokens once a person has agreed, at the provider's own site, in their own browser.

Janus holds that exchange. Two settings are needed beyond the client pair — the authorisation page
alongside the token endpoint — and one prerequisite lives outside Janus:

```
JANUS_PUBLIC_URL=https://janus.example.com     # where a browser reaches this deployment
JANUS_CONSOLE_URL=https://janus.example.com    # where to send people back afterwards
```

Both Compose files derive these from the host the deployment already declares, so a Compose
deployment sets nothing here. They are for a deployment that runs the image some other way.

**Register `{JANUS_PUBLIC_URL}/oauth/callback` with every provider** as the redirect URL, or the
authorisation is refused for a redirect nobody declared. The console shows the exact address on the
page of the API, beside its sign-in, and warns when it is still the localhost default; the server logs the same warning
at startup.

What happens then: the console sends the operator to the provider with a single-use `state` and a
PKCE challenge (RFC 7636); the provider returns to `/oauth/callback`, which is the one admin path
answering unauthenticated — a cross-site navigation carries no session cookie, so the `state` is what
it is trusted on. Janus swaps the code, writes the refresh token to OpenBao **beside** the client
secret, and renews access from it thereafter, storing a rotated refresh token whenever one is
returned. A provider that returns no refresh token is reported rather than recorded as working.

Until somebody agrees, the credential says so — `awaitingAuthorization` — and the gateway refuses the
call rather than sending an anonymous one. Withdrawing consent deletes the refresh token; revoking it
at the provider stays with the person who granted it.

### Signed requests

`HMAC_SIGNATURE` covers the exchanges — Binance, Coinbase, Kraken. There is no agreed
canonicalisation, so the string to sign is recorded per API as a template, and everything outside its
placeholders is copied through literally:

| Placeholder | What it becomes |
| --- | --- |
| `{method}` | the HTTP method, uppercase |
| `{path}` | the target path, no host and no query |
| `{query}` | the final query string, timestamp included |
| `{body}` | the request body as it will be sent |
| `{timestamp}` / `{timestamp_ms}` | seconds, or milliseconds — the unit follows from which one is used |

The signature is computed last, once the address and body are settled, and travels in either a header
or a query parameter — exactly one, which the console enforces. Coinbase signs
`{timestamp}{method}{path}{body}` into a header; Binance signs `{query}` and appends the result to
the address. Both are preset in the console. The key half of `key:secret` identifies the signer in
its own header; the secret half never leaves the process.
