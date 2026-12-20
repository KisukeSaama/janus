# AI assistants (MCP) and `JANUS.md`

Janus serves a [Model Context Protocol](https://modelcontextprotocol.io) endpoint at
`$JANUS_PUBLIC_URL/mcp` (Streamable HTTP, stateless). An assistant connected to it can list, create,
change and delete APIs, apps and grants, list credentials as metadata, ping an API, and fetch the
`JANUS.md` for an app so it can write it into that app's repository (`get_janus_md`).

The two are not alternatives. `JANUS.md` is for the agent working **in a repository**: how its code
calls APIs through the gateway, and which ones it may call. MCP is for the assistant working **in the
console**: registering those APIs and granting them. The file is written by the server, so the one
downloaded from the console and the one fetched over MCP are the same file. It is dated, and tells an
agent that a listed API refused with 403 `grant_missing` means the file is stale — fetch it again,
do not work around it; and that an API it lacks may be registered over MCP with the operator's
agreement, or asked for otherwise. Both are documented in the console under **Documentation → AI coding** (`/docs/ai`).

```sh
claude mcp add --transport http janus https://janus.example.com/mcp
```

The assistant authenticates with OAuth 2.1, as the MCP specification prescribes: it registers
itself (RFC 7591), sends a browser to the console, and a signed-in person approves it on a consent
screen that shows where the code will be sent. From then on it acts **as that person, with that
person's role** — an ordinary account cannot change the API catalogue through MCP any more than it
can in the console — and its changes are journalled under their name, marked `via MCP: <client>`.
Tokens are opaque, stored hashed, bound to the `/mcp` resource, and stop working when the account
is disabled or its password changes. **Reference → AI coding** lists and revokes them.

An assistant acts in its person's own workspace until told otherwise. `list_delegations` lists the
accounts that delegated access to that person, and `act_as` switches the connection to one of them
(or back with `self`); the choice is stored on the connection and checked against the delegation on
every call. Each tool then needs the level its catalogue entry implies — a reading tool `VIEWER`, a
destructive one `MANAGER`, any other `EDITOR` — except the catalogue's (`list_apis` to `ping_api`),
which need only a standing delegation and are then decided by the person's own role, so an
administrator acting for somebody still manages the APIs. The switch is journalled in the owner's activity, and
console links it hands out carry `?as=<owner>` so the console opens the right workspace. A delegation
that ends while an assistant acts under it makes every tool refuse, saying so, until it calls
`act_as` again.

Two things never pass through an assistant: secrets and API keys. No tool returns either, and a test
drives every tool and every refusal against a vault full of sentinel values to prove it
(`backend/crates/oauth/tests/sentinel.rs`). The assistant can still onboard a service end to end,
because it only ever handles references:

1. **A credential is requested, not created.** `request_credential` makes the record without its
   value (`status: awaiting_secret`, or `awaiting_connection` for an API that connects a person's
   account) and answers a console link, `/credentials/<id>/provide`. The link is not a token: it works
   only for the owner, signed in. `await_credential` says where it stands; a client that declared URL
   elicitation at `initialize` is asked to open the page itself (JSON-RPC error `-32042`), others get
   the link to relay. Grants may point at it meanwhile, and the gateway refuses them with
   `credential_not_provided` until it is answered. A request nobody answers within
   `JANUS_CREDENTIAL_REQUEST_TTL` is removed, with its grants, and its owner told.
2. **A service fetches its own key** (OAuth 2.0 device authorization, RFC 8628). `create_app`
   returns no key and says so; the service is configured with `JANUS_URL` and
   `JANUS_APPLICATION_ID`, neither secret, and at first boot follows the *Bootstrap* section of its
   `JANUS.md`: it asks `/oauth/device_authorization`, logs a user code, and polls `/oauth/token`.
   Somebody approves the code at `/enroll` in the console, which shows the service, the address and
   the client that asked; the service then receives a freshly issued key exactly once, as a rotation
   would issue it. The same device code presented again is refused and the owner alerted.
3. **An assistant may approve only a first key, for a service it just registered.**
   `approve_enrollment` needs the *enroll* capability, which the person ticks on the consent screen
   (unticked by default), and a service created by this same connection within
   `JANUS_MCP_ENROLLMENT_WINDOW`, never enrolled, with exactly one enrolment waiting and none
   approved. Everything else is refused with the console link where a person approves it. An
   approved enrolment that its service has not collected yet still counts as waiting, for a person
   too: two keys going out for one service would cut off whichever collected first.

The other guardrails assume the assistant may be talked into anything by what it reads. Over MCP,
an API that holds credentials cannot be pointed elsewhere (address, slug, authentication strategy and
where the secret goes, token and connection endpoints and their scopes, GraphQL path), nor deleted;
only a URL's scheme and host are compared case-blind, since `/V1` and `/v1` are two resources. One
connection creates at most `JANUS_MCP_MAX_GRANTS_PER_DAY` grants a day, its owner told when it reaches that, and cannot move an
existing grant to another app, API or credential instead (`update_grant` changes what a grant allows,
never what it binds); and asking for
credentials and approving enrolments are rate-limited per connection. Every refusal is a tool error
carrying `{"code", "message", "consoleUrl"}`: what an assistant may not do alone, a person still can.

Behind a reverse proxy, `/mcp` (exact) and `/.well-known/` must reach Janus. Both deployments
forward everything to the one binary, which serves the console too; `/mcp/authorize` is the
console's consent screen. `JANUS_PUBLIC_URL` is the
OAuth issuer, so it must be the address clients use. Token lifetimes: `JANUS_MCP_ACCESS_TOKEN_TTL`
(1h) and `JANUS_MCP_REFRESH_TOKEN_TTL` (30d).
