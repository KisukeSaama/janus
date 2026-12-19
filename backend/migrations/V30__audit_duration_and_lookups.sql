-- What the redesigned console reads from the journal: how long a proxied call took, a service's or an
-- API's own events, when a service last called at all or called one API, and how many calls a span
-- holds.

-- How long the gateway spent on a call, from the request's arrival to its answer (for a stream, to the
-- moment it opened). Null for everything that is not a proxied call and for every row written before
-- this migration.
ALTER TABLE audit_events
  ADD COLUMN duration_ms INTEGER;

-- A gateway event names its service in actor_id (the application's identifier as text) and its API in
-- provider_id. Every read is scoped to an owner first, so the owner leads each index.
--
-- The table is written once per proxied call, so each index here is paid for on every call: there are
-- two full ones, not one per question.
--
-- One service's events, a service's events on one API newest first, and the latest call of a service
-- on each API it ever called (which is also how the latest call of the service is found: one probe
-- per API, never a read of the service's history). A grant that was never used answers "never" from
-- one probe as well.
CREATE INDEX idx_audit_owner_actor_provider_occurred_at
  ON audit_events(owner_id, actor_id, provider_id, occurred_at);
-- One API's events, newest first.
CREATE INDEX idx_audit_owner_provider_occurred_at ON audit_events(owner_id, provider_id, occurred_at);

-- The two small halves of the journal, so that neither is found by reading through the traffic:
-- what people and their assistants changed, and the calls that did not succeed. Counting a span's
-- calls is then three reads of indexes (everything, minus what is not a call; and the failures),
-- none of the table.
CREATE INDEX idx_audit_owner_changes ON audit_events(owner_id, occurred_at)
  WHERE action <> 'GATEWAY_REQUEST';
CREATE INDEX idx_audit_owner_failed_calls ON audit_events(owner_id, occurred_at)
  WHERE action = 'GATEWAY_REQUEST' AND outcome <> 'SUCCESS';
