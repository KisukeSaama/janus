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

/** One file per namespace, one owner per file. The key of a message starts with its file's name. */
export const en = { common, overview, setup, services, apis, access, activity, notifications, settings, docs, standalone };
