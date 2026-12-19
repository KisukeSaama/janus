import { access } from './access';
import { activity } from './activity';
import { apis } from './apis';
import { common } from './common';
import { docs } from './docs';
import { notifications } from './notifications';
import { overview } from './overview';
import { services } from './services';
import { settings } from './settings';
import { setup } from './setup';
import { standalone } from './standalone';

import type { Dictionary } from '../index';
import type { Messages } from '../types';

export const fr: Messages<Dictionary> = { common, overview, setup, services, apis, access, activity, notifications, settings, docs, standalone };
