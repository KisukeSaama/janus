import type { overview as en } from '../en/overview';
import type { Messages } from '../types';

export const overview: Messages<typeof en> = {
  title: 'Vue d’ensemble',
  connect: 'Connecter un service',
  welcome: 'Rien n’est encore configuré. Connectez un premier service à une API.',
  kpi: {
    services: 'Services',
    apis: 'API',
    calls: 'Appels, 24 h',
    failed: 'Échecs, 24 h',
  },
  todo: {
    title: 'À faire',
    what: 'Quoi',
    on: 'Sur',
    action: 'Action',
    empty: 'Rien à faire.',
    api: 'API',
    service: 'Service',
  },
};
