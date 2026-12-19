import type { notifications as en } from '../en/notifications';
import type { Messages } from '../types';

/** Messages of the notifications bell: how serious, what happened to which object, and one link to act. */
export const notifications: Messages<typeof en> = {
  title: 'Notifications',
  bellUnread: 'Notifications, {unread}',
  'unread#one': '{count} non lue',
  'unread#other': '{count} non lues',
  markRead: 'Tout marquer comme lu',
  empty: 'Aucune notification',
  error: 'Les notifications n’ont pas pu être chargées.',
  dismiss: 'Ignorer : {name}',
  severity: {
    CRITICAL: 'Critique',
    WARN: 'Avertissement',
    INFO: 'Info',
  },
  expiry: {
    expired: 'Le secret de {name} a expiré',
    soon: 'Le secret de {name} expire {when}',
  },
  kind: {
    ENROLLMENT_REQUESTED_AGAIN: '{name} redemande une clé',
    ENROLLMENT_CONTESTED: 'Plusieurs demandes de clé attendent pour {name}',
    ENROLLMENT_REPLAYED: 'Un code de clé déjà utilisé pour {name} a été présenté de nouveau',
    ENROLLMENT_DELIVERED: '{name} a récupéré sa clé',
    CREDENTIAL_REQUEST_EXPIRED: 'La demande de secret pour {name} a expiré',
    MCP_GRANT_CEILING: 'Un assistant a atteint sa limite quotidienne de nouveaux accès',
  },
  body: {
    ENROLLMENT_REQUESTED_AGAIN: 'Il en a déjà une. Refusez la demande, sauf si vous avez réinstallé le service.',
    ENROLLMENT_CONTESTED: 'Refusez celles que vous ne reconnaissez pas, puis redémarrez le service.',
    ENROLLMENT_REPLAYED: 'Quelque chose détient une copie du code. Renouvelez la clé en cas de doute.',
    ENROLLMENT_DELIVERED: 'Renouvelez la clé si cette adresse n’est pas la vôtre.',
    CREDENTIAL_REQUEST_EXPIRED: 'Personne ne l’a saisi à temps. Redemandez à l’assistant s’il est toujours nécessaire.',
    MCP_GRANT_CEILING: 'Donnez les accès suivants depuis cette console aujourd’hui.',
  },
  verb: {
    review: 'Examiner la demande',
    openApi: 'Ouvrir l’API',
    openAssistants: 'Ouvrir les assistants',
  },
};
