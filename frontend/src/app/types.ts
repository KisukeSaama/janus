import type { Identity } from '../api';

import type { DelegationLevel } from '../api';

/**
 * What the shell hands every page: who is signed in, for what an administrator alone may see.
 * The person's own role travels with them into a workspace they act in, as on the server.
 */
export type PageProps = { identity: Identity };

export const isAdmin = (identity: Identity) => identity.role !== 'USER';

const RANK: Record<DelegationLevel, number> = { VIEWER: 0, EDITOR: 1, MANAGER: 2 };

/**
 * Whether this session may do what `need` stands for in the workspace it shows: always in one's
 * own; within the delegation's level in somebody else's. For hiding what would only be refused.
 */
export const may = (identity: Identity, need: DelegationLevel) =>
  !identity.actingFor || RANK[identity.actingFor.level] >= RANK[need];
