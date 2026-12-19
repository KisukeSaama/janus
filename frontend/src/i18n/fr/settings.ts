import type { settings as en } from '../en/settings';
import type { Messages } from '../types';

export const settings: Messages<typeof en> = {
  title: 'Réglages',
  tabs: {
    accounts: 'Comptes',
    assistants: 'Assistants',
    deployment: 'Déploiement',
  },
};
