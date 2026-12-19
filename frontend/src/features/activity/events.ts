import type { Audit } from '../../api';

export const OUTCOMES = ['SUCCESS', 'DENIED', 'THROTTLED', 'ERROR'] as const;
export type Outcome = (typeof OUTCOMES)[number];

export const OUTCOME_TONE: Record<string, 'success' | 'warning' | 'danger' | 'neutral'> = {
  SUCCESS: 'success',
  DENIED: 'danger',
  THROTTLED: 'warning',
  ERROR: 'danger',
};

export const toneOf = (outcome: string) => (Object.hasOwn(OUTCOME_TONE, outcome) ? OUTCOME_TONE[outcome] : 'neutral');

export const PERIODS = ['1h', '24h', '7d', '30d', 'all'] as const;
export type Period = (typeof PERIODS)[number];
export const DEFAULT_PERIOD: Period = '7d';

const PERIOD_HOURS: Record<Period, number | null> = { '1h': 1, '24h': 24, '7d': 24 * 7, '30d': 24 * 30, all: null };

/** The inclusive lower bound a period asks the server for; none for "all". */
export function periodStart(period: Period, now = Date.now()): string | undefined {
  const hours = PERIOD_HOURS[period];
  return hours === null ? undefined : new Date(now - hours * 3_600_000).toISOString();
}

/** A call through the gateway, as opposed to a change somebody (or Janus) made. */
export const isCall = (event: Audit) => event.action === 'GATEWAY_REQUEST' || event.action === 'GATEWAY_AUTHENTICATION';

const CACHE = new Set(['HIT', 'MISS', 'REVALIDATED', 'STALE', 'COALESCED', 'BYPASS']);

export type CallDetail = {
  /** How the answer was obtained: one of the six cache outcomes. */
  cache?: string;
  /** The GraphQL operation, as the gateway read it: `query Orders [orders]`. */
  graphql?: string;
  /** How many times the API was asked, when more than once. */
  attempts?: number;
  /** Whatever else the gateway noted: a reason for a refusal, a converted format. */
  note?: string;
};

/**
 * The gateway writes one line per call: `[graphql <operations>, ]<CACHE>[, N attempts][, note…]`,
 * or the reason alone when it refused. This reads the parts back; anything it does not recognise
 * stays in `note`, word for word.
 */
export function parseDetail(detail: string | undefined): CallDetail {
  if (!detail) return {};
  const parsed: CallDetail = {};
  let rest = detail;

  if (rest.startsWith('graphql')) {
    const unread = 'graphql, persisted query not read';
    const operations = /^graphql (.*\])(?:, |$)/.exec(rest);
    if (rest.startsWith(unread)) {
      parsed.graphql = 'persisted query';
      rest = rest.slice(unread.length).replace(/^, /, '');
    } else if (operations) {
      parsed.graphql = operations[1];
      rest = rest.slice(operations[0].length);
    }
  }

  const parts = rest.split(', ').filter(Boolean);
  if (parts.length && CACHE.has(parts[0])) parsed.cache = parts.shift();
  const attempts = parts.length ? /^(\d+) attempts$/.exec(parts[0]) : null;
  if (attempts) {
    parsed.attempts = Number(attempts[1]);
    parts.shift();
  }
  if (parts.length) parsed.note = parts.join(', ');
  return parsed;
}
