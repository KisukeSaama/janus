-- Delegated access: one person lets another act in their workspace, at a level they choose, the way a
-- streamer lets an editor into their dashboard. The delegate switches to "acting for" the owner, and
-- from then on reads and changes the owner's services, credentials and grants as the owner would,
-- within the level, while the journal keeps naming the delegate as the one who acted.
--
-- A delegation is between two accounts and carries nothing else: no record is copied or shared, and
-- ownership never moves. Ending it (either side may) takes effect on the next request, because the
-- level is read on every request rather than remembered in a session.
CREATE TABLE delegations (
  owner_id UUID NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  delegate_id UUID NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  -- VIEWER reads; EDITOR also creates and changes, secrets included; MANAGER also deletes.
  level VARCHAR(16) NOT NULL CHECK (level IN ('VIEWER', 'EDITOR', 'MANAGER')),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (owner_id, delegate_id),
  CONSTRAINT ck_delegation_not_self CHECK (owner_id <> delegate_id)
);

-- "Whom may I act for", read by the console's switcher and by the MCP tools.
CREATE INDEX idx_delegation_delegate ON delegations(delegate_id);

-- The account an assistant's connection currently acts for, when it is not its own person's. Chosen
-- by the assistant (the act_as tool) among the delegations that person holds, and checked again on
-- every call. Null is the person themselves.
ALTER TABLE mcp_connections
  ADD COLUMN acting_for UUID REFERENCES accounts(id) ON DELETE SET NULL;
