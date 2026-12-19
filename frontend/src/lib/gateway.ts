/**
 * The gateway as a calling service sees it: its address, a sample call, and a real test call.
 */

/** `Payments API v2` becomes `payments-api-v2`, which is what the address of an API accepts. */
export function toSlug(name: string): string {
  return (
    name
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .slice(0, 60)
      // Trimmed after the cut: a truncation that lands on a hyphen would be refused by the server.
      .replace(/^-+|-+$/g, '')
  );
}

/** A path in the form the gateway expects: absolute, trimmed. `v1/orders` means `/v1/orders`. */
export function absolutePath(pattern: string): string {
  const value = pattern.trim();
  if (!value) return '';
  return value.startsWith('/') ? value : `/${value}`;
}

/** `/gateway/<slug>`: the address of an API, without the origin. */
export const gatewayPath = (slug: string) => `/gateway/${slug}`;

export function gatewayUrl(slug: string, origin = window.location.origin): string {
  return `${origin.replace(/\/$/, '')}${gatewayPath(slug)}`;
}

export function curlFor(slug: string, path: string, serviceId: string, key: string): string {
  return [
    `curl ${gatewayUrl(slug)}${absolutePath(path) || '/'}`,
    `  -H "X-Janus-Application-Id: ${serviceId}"`,
    `  -H "X-Janus-Api-Key: ${key}"`,
  ].join(' \\\n');
}

export type ProbeResult = {
  /** `forwarded` means the call reached the API, whatever the API then answered. */
  verdict: 'forwarded' | 'refused' | 'unreachable';
  status: number;
  /** Janus's own explanation, when Janus is the one refusing. */
  detail?: string;
  correlationId?: string;
  millis: number;
};

/**
 * Calls the gateway the way a service would: same origin, the two Janus headers, nothing else. The
 * console holds the key for one moment, right after it was issued, and this is its only use of it.
 *
 * A refusal by Janus and one by the API look the same by status alone; they are told apart by the
 * media type, since Janus answers `application/problem+json`.
 */
export async function probeGateway(
  slug: string,
  path: string,
  serviceId: string,
  key: string,
  method = 'GET',
): Promise<ProbeResult> {
  const started = performance.now();
  let response: Response;
  try {
    response = await fetch(`${gatewayPath(slug)}${absolutePath(path) || '/'}`, {
      method,
      headers: { 'X-Janus-Application-Id': serviceId, 'X-Janus-Api-Key': key },
      cache: 'no-store',
    });
  } catch {
    return { verdict: 'unreachable', status: 0, millis: Math.round(performance.now() - started) };
  }

  const millis = Math.round(performance.now() - started);
  const correlationId = response.headers.get('X-Janus-Correlation-Id') ?? undefined;
  const fromJanus = (response.headers.get('content-type') ?? '').includes('problem+json');

  if (response.ok || !fromJanus) return { verdict: 'forwarded', status: response.status, correlationId, millis };

  const problem: { detail?: string; title?: string } | null = await response.json().catch(() => null);
  return { verdict: 'refused', status: response.status, detail: problem?.detail ?? problem?.title, correlationId, millis };
}
