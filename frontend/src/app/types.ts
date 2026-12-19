import type { Identity } from '../api';

/** What the shell hands every page: who is signed in, for what an administrator alone may see. */
export type PageProps = { identity: Identity };

export const isAdmin = (identity: Identity) => identity.role !== 'USER';
