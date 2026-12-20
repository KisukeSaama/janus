import type { Identity } from '../api';

import type { DelegationLevel } from '../api';

/**
 * What the shell hands every page: who is signed in, for what an administrator alone may see.
 * While acting for somebody this is `asMember(identity)`: the person's own role does not travel.
 */
export type PageProps = { identity: Identity };

export const isAdmin = (identity: Identity) => identity.role !== 'USER' && !identity.actingFor;

/**
 * The identity pages work with: while this session acts for somebody, an ordinary member of their
 * workspace, whatever the person's own role. The server applies the same rule.
 */
export const asMember = (identity: Identity): Identity => (identity.actingFor ? { ...identity, role: 'USER' } : identity);

const RANK: Record<DelegationLevel, number> = { VIEWER: 0, EDITOR: 1, MANAGER: 2 };

/**
 * Whether this session may do what `need` stands for in the workspace it shows: always in one's
 * own; within the delegation's level in somebody else's. For hiding what would only be refused.
 */
export const may = (identity: Identity, need: DelegationLevel) =>
  !identity.actingFor || RANK[identity.actingFor.level] >= RANK[need];
