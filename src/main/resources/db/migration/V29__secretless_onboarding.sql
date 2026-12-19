-- An assistant connected over MCP can now take a service from nothing to working without a secret
-- ever passing through it. It handles references only: an identifier, a console link that needs a
-- sign-in, a user code a person compares. Three things make that possible, and each needs state.
--
-- 1. A credential can exist before its value does. The assistant asks for it; the person who owns
--    the account types the value in the console, or connects their account at the provider. Until
--    then the gateway refuses to use it, and a request nobody answers lapses.
-- 2. A service fetches its own key (OAuth 2.0 device authorization, RFC 8628). It asks Janus for an
--    enrolment, a person (or, within narrow limits, the assistant that registered it) approves the
--    code it shows, and the key is handed to the service itself, once.
-- 3. What an assistant may do on its own is bounded per connection: whether it may approve an
--    enrolment at all is a choice made on the consent screen, and how many grants it may create in a
--    day is capped.

-- 1. Requested credentials --------------------------------------------------------------------------

ALTER TABLE credentials
  -- True from the request until the value is stored or the account connected. The gateway reads it
  -- before OpenBao: nothing is fetched for a credential that has nothing behind it.
  ADD COLUMN awaiting_provision BOOLEAN NOT NULL DEFAULT FALSE,
  -- When an assistant asked for it; kept afterwards, because how a record came to be is history.
  ADD COLUMN requested_at TIMESTAMPTZ,
  -- Which assistant asked, by the name its client gave itself: what the owner reads on the entry page
  -- to recognise the request as one they expected.
  ADD COLUMN requested_by VARCHAR(120),
  -- Until when the request stands. Cleared once it is answered: a provided credential no longer
  -- expires as a request (its own expires_at is the secret's deadline, a different promise).
  ADD COLUMN request_expires_at TIMESTAMPTZ,
  ADD CONSTRAINT ck_credential_request CHECK (NOT awaiting_provision OR request_expires_at IS NOT NULL);

-- The sweep reads unanswered requests by deadline, and nothing else.
CREATE INDEX idx_credentials_request_expiry ON credentials(request_expires_at) WHERE awaiting_provision;

-- 2. Applications that fetch their own key ---------------------------------------------------------

ALTER TABLE applications
  -- Where the record was made. An assistant may hand a key only to a service it registered itself,
  -- through this same connection, recently: anything else is a person's decision.
  ADD COLUMN created_via VARCHAR(16) NOT NULL DEFAULT 'console' CHECK (created_via IN ('console', 'mcp')),
  -- Not a foreign key: a connection is deleted when it is revoked or replayed, and the record of which
  -- one made the service must not go with it (nor take the service along).
  ADD COLUMN created_by_mcp_connection UUID,
  -- When the service last received a key through an enrolment. Null until it first did, which is
  -- what makes a second enrolment for the same service an event worth telling somebody about.
  ADD COLUMN enrolled_at TIMESTAMPTZ;

-- One device authorization (RFC 8628) per row. The device code is the service's bearer for the key it
-- will be handed, so only its SHA-256 is kept; the user code is what a person compares with what the
-- service printed. It is hashed as well, which keeps it out of a casual read but not from a dump (eight
-- of twenty letters are enumerated in seconds): it expires within minutes and approves nothing without
-- the owner's own console session.
CREATE TABLE application_enrollments (
  id UUID PRIMARY KEY,
  application_id UUID NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
  device_code_hash VARCHAR(64) NOT NULL,
  user_code_hash VARCHAR(64) NOT NULL,
  status VARCHAR(16) NOT NULL CHECK (status IN ('PENDING', 'APPROVED', 'DENIED', 'DELIVERED')),
  -- What the console shows the person deciding: where the request came from. Stated by the network
  -- and by the client, so evidence rather than proof.
  requester_address VARCHAR(64),
  requester_agent VARCHAR(255),
  requested_at TIMESTAMPTZ NOT NULL,
  expires_at TIMESTAMPTZ NOT NULL,
  -- RFC 8628 §3.5: grows by five seconds every time the device polls faster than it was told to.
  poll_interval_seconds INTEGER NOT NULL,
  last_polled_at TIMESTAMPTZ,
  decided_at TIMESTAMPTZ,
  decided_by UUID REFERENCES accounts(id) ON DELETE SET NULL,
  decided_via VARCHAR(16) CHECK (decided_via IN ('console', 'mcp')),
  -- When the device was given its final answer (the key, a refusal, or "expired"). Anything presented
  -- with the same device code after that is a replay.
  closed_at TIMESTAMPTZ,
  -- The owner is told about a replay once per enrolment; every replay is still journalled.
  replay_alerted_at TIMESTAMPTZ,
  CONSTRAINT uq_enrollment_device_code UNIQUE (device_code_hash),
  CONSTRAINT uq_enrollment_user_code UNIQUE (user_code_hash)
);

CREATE INDEX idx_enrollment_application ON application_enrollments(application_id, status);
CREATE INDEX idx_enrollment_requested ON application_enrollments(requested_at);

-- 3. What a connection may do on its own -----------------------------------------------------------

-- Chosen on the consent screen, unticked by default, carried from the request to the connection it
-- becomes. A list rather than a flag so the next one is a value, not a column.
ALTER TABLE mcp_authorizations
  ADD COLUMN capabilities TEXT[] NOT NULL DEFAULT '{}' CHECK (capabilities <@ ARRAY['enroll']::TEXT[]);

ALTER TABLE mcp_connections
  ADD COLUMN capabilities TEXT[] NOT NULL DEFAULT '{}' CHECK (capabilities <@ ARRAY['enroll']::TEXT[]),
  -- What the client declared at initialize (capabilities.elicitation.url). The server is stateless,
  -- so the connection the bearer names is where it is remembered.
  ADD COLUMN url_elicitation BOOLEAN NOT NULL DEFAULT FALSE;

-- What a connection did that a ceiling counts. Rows go with the connection: a new consent is a new
-- decision by a person, and starts its own count.
CREATE TABLE mcp_actions (
  id UUID PRIMARY KEY,
  connection_id UUID NOT NULL REFERENCES mcp_connections(id) ON DELETE CASCADE,
  action VARCHAR(32) NOT NULL CHECK (action IN ('GRANT_CREATED', 'GRANT_CEILING_NOTIFIED')),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_mcp_actions_window ON mcp_actions(connection_id, action, created_at);

-- Notifications: more than expiry ---------------------------------------------------------------------

-- An announcement was always about a credential's deadline. The onboarding flow raises others — a key
-- delivered, a code replayed, an enrolment contested, a request that lapsed, a ceiling reached — so a
-- row now says which kind it is, and the columns only an expiry has become optional for the others.
ALTER TABLE notifications
  ADD COLUMN kind VARCHAR(40) NOT NULL DEFAULT 'CREDENTIAL_EXPIRY' CHECK (kind IN (
    'CREDENTIAL_EXPIRY', 'ENROLLMENT_REQUESTED_AGAIN', 'ENROLLMENT_REPLAYED', 'ENROLLMENT_DELIVERED',
    'ENROLLMENT_CONTESTED', 'CREDENTIAL_REQUEST_EXPIRED', 'MCP_GRANT_CEILING')),
  ALTER COLUMN stage DROP NOT NULL,
  ALTER COLUMN credential_id DROP NOT NULL,
  ALTER COLUMN credential_name DROP NOT NULL,
  ALTER COLUMN provider_name DROP NOT NULL,
  ALTER COLUMN expires_at DROP NOT NULL,
  ADD COLUMN application_id UUID REFERENCES applications(id) ON DELETE CASCADE,
  -- Copied, like the other names: the sentence stays readable after a rename or a deletion.
  ADD COLUMN application_name VARCHAR(120),
  -- What the console prints beside the sentence: an address, a client name. Never a secret.
  ADD COLUMN detail VARCHAR(500),
  ADD CONSTRAINT ck_notification_expiry_shape CHECK (kind <> 'CREDENTIAL_EXPIRY' OR (
    stage IS NOT NULL AND credential_id IS NOT NULL AND credential_name IS NOT NULL
    AND provider_name IS NOT NULL AND expires_at IS NOT NULL));
