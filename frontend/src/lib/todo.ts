/**
 * The "To do" list of Overview: what needs a person, on which object, and the one place to do it.
 * Derived from records already in hand; an empty list means nothing is waiting.
 */
import type { Application, Credential, Grant, Provider } from '../api';
import type { MessageKey } from '../i18n';

import { paths } from '../app/routes';

import { apiState, awaitsKey, credentialFor, isKeyOld, type Tone } from './domain';

export type TodoKind =
  | 'secretExpired'
  | 'secretMissing'
  | 'secretRequested'
  | 'waitingSignIn'
  | 'keyWaiting'
  | 'secretExpiresSoon'
  | 'neverSeen'
  | 'keyOld';

export type TodoItem = {
  /** Stable across renders: the kind and the record. */
  id: string;
  kind: TodoKind;
  /** Which of the two objects it is about, and which one. */
  object: 'api' | 'service';
  objectId: string;
  objectName: string;
  tone: Tone;
  /** The date the sentence quotes, when it has one: an expiry, the day a key was issued. */
  date?: string;
  /** The label of the row's button, and where it leads. */
  verb: MessageKey;
  to: string;
};

/** Most urgent first; the order of this list is the order of the table. */
const ORDER: TodoKind[] = [
  'secretExpired',
  'secretMissing',
  'secretRequested',
  'waitingSignIn',
  'keyWaiting',
  'secretExpiresSoon',
  'keyOld',
  'neverSeen',
];

const TONE: Record<TodoKind, Tone> = {
  secretExpired: 'danger',
  secretMissing: 'warning',
  secretRequested: 'warning',
  waitingSignIn: 'warning',
  keyWaiting: 'warning',
  secretExpiresSoon: 'warning',
  keyOld: 'neutral',
  neverSeen: 'neutral',
};

export function deriveTodo(
  {
    services,
    providers,
    credentials,
    grants,
    keyRotationDays = 0,
    lastCallByService,
  }: {
    services: Application[];
    providers: Provider[];
    credentials: Credential[];
    grants: Grant[];
    keyRotationDays?: number;
    /** When the page knows each service's last call: `null` for a service that never made one. */
    lastCallByService?: Record<string, string | null>;
  },
  now = Date.now(),
): TodoItem[] {
  const items: TodoItem[] = [];

  for (const provider of providers) {
    const credential = credentialFor(provider.id, credentials);
    // An API of the shared catalogue the account never touched is not work: only one it started
    // with (a record exists) or already lets a service call.
    const used = grants.some((g) => g.providerId === provider.id);
    if (!credential && !used) continue;
    const api = (kind: TodoKind, verb: MessageKey, date?: string): TodoItem => ({
      id: `${kind}:${provider.id}`,
      kind,
      object: 'api',
      objectId: provider.id,
      objectName: provider.name,
      tone: TONE[kind],
      date,
      verb,
      to: paths.api(provider.id),
    });
    switch (apiState(provider, credential, now)) {
      case 'secretMissing':
        items.push(api('secretMissing', 'common.todo.verb.addSecret'));
        break;
      case 'requested':
        items.push(api('secretRequested', 'common.todo.verb.addSecret', credential?.requestExpiresAt ?? undefined));
        break;
      case 'waitingSignIn':
        items.push(api('waitingSignIn', 'common.todo.verb.signIn'));
        break;
      case 'expired':
        items.push(api('secretExpired', 'common.todo.verb.replaceSecret', credential?.expiresAt));
        break;
      case 'expiresSoon':
        items.push(api('secretExpiresSoon', 'common.todo.verb.replaceSecret', credential?.expiresAt));
        break;
      default:
        break;
    }
  }

  for (const service of services) {
    if (!service.enabled) continue;
    const item = (kind: TodoKind, verb: MessageKey, to: string, date?: string): TodoItem => ({
      id: `${kind}:${service.id}`,
      kind,
      object: 'service',
      objectId: service.id,
      objectName: service.name,
      tone: TONE[kind],
      date,
      verb,
      to,
    });
    if (awaitsKey(service)) {
      // The approval page asks for the code the service printed; the console never knows it.
      items.push(item('keyWaiting', 'common.todo.verb.approveKey', paths.enroll));
      continue;
    }
    if (lastCallByService && lastCallByService[service.id] === null) {
      items.push(item('neverSeen', 'common.todo.verb.openService', paths.service(service.id)));
    }
    if (isKeyOld(service, keyRotationDays, now)) {
      items.push(item('keyOld', 'common.todo.verb.rotateKey', paths.service(service.id), service.apiKeyRotatedAt));
    }
  }

  return items.sort(
    (a, b) => ORDER.indexOf(a.kind) - ORDER.indexOf(b.kind) || a.objectName.localeCompare(b.objectName),
  );
}

/** The sentence of a row. Kinds that quote a date take it as `{when}`, already formatted. */
export const todoLabel = (kind: TodoKind): MessageKey => `common.todo.${kind}`;
