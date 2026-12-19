import { useMemo } from 'react';

import { useAudit, type Audit } from '../../api';

/**
 * A call a service made through the gateway, as the journal records it. The journal also names the
 * API it was for, which the shared `Audit` type does not declare yet.
 */
export type Call = Audit & { providerId?: string };

/** How far back the console looks to answer "when did it last call": the journal's largest page. */
const WINDOW = 200;

/**
 * The most recent gateway calls, read once for a whole screen.
 *
 * The journal cannot be asked for one service or one API, so the latest page is read and narrowed
 * here. `complete` says whether that page is the whole journal: only then does "no call found" mean
 * "never called" rather than "not in the last two hundred events".
 */
export function useCalls() {
  const audit = useAudit(0, WINDOW);
  return useMemo(() => {
    const events = (audit.data?.content ?? []) as Call[];
    const calls = events.filter((event) => event.action === 'GATEWAY_REQUEST').sort((a, b) => b.occurredAt.localeCompare(a.occurredAt));
    const complete = audit.data ? (audit.data.totalElements ?? 0) <= events.length : false;
    const byService = new Map<string, string>();
    const byApi = new Map<string, string>();
    const byPair = new Map<string, string>();
    for (const call of calls) {
      if (call.actorId && !byService.has(call.actorId)) byService.set(call.actorId, call.occurredAt);
      if (call.providerId && !byApi.has(call.providerId)) byApi.set(call.providerId, call.occurredAt);
      const pair = pairKey(call.actorId, call.providerId);
      if (call.actorId && call.providerId && !byPair.has(pair)) byPair.set(pair, call.occurredAt);
    }
    /** A date, `null` for "looked everywhere, none", `undefined` for "not known". */
    const last = (map: Map<string, string>, id: string) => map.get(id) ?? (complete ? null : undefined);
    return {
      calls,
      isPending: audit.isPending,
      isError: audit.isError,
      isFetching: audit.isFetching,
      refetch: audit.refetch,
      lastOfService: (id: string) => last(byService, id),
      lastOfApi: (id: string) => last(byApi, id),
      lastOfAccess: (serviceId: string, apiId: string) => last(byPair, pairKey(serviceId, apiId)),
    };
  }, [audit.data, audit.isPending, audit.isError, audit.isFetching, audit.refetch]);
}

const pairKey = (serviceId?: string, apiId?: string) => `${serviceId ?? ''}>${apiId ?? ''}`;

export type Calls = ReturnType<typeof useCalls>;
