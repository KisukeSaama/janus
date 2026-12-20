import { ArrowLeftRight, Check, ChevronsUpDown, Users } from 'lucide-react';

import { useActAs, useWorkspaces, type Identity } from '../api';
import { Button, Menu, Note, useToast, type MenuItem } from '../components';
import { useI18n } from '../i18n';
import { useErrorMessage } from '../lib/errors';

const initials = (name: string) =>
  name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((part) => part[0]?.toUpperCase())
    .join('');

/**
 * Whose workspace the console shows, and the others this person may switch to: their own, then
 * every account that delegated access to them. Drawn only for somebody who has somewhere else to
 * go, so the many people nobody let in never see it.
 */
export function WorkspaceSwitcher({ identity }: { identity: Identity }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const workspaces = useWorkspaces();
  const actAs = useActAs();
  const others = workspaces.data ?? [];
  const acting = identity.actingFor;

  if (!acting && others.length === 0) return null;

  const current = acting ?? { id: identity.id, displayName: identity.displayName };
  const go = (ownerId: string | null, name: string) =>
    actAs.mutate(ownerId, {
      onSuccess: () => toast.success(t('common.workspace.switched', { name })),
      onError: (error) => toast.error(describe(error)),
    });

  const items: MenuItem[] = [
    {
      id: 'self',
      label: identity.displayName,
      description: t('common.workspace.own'),
      icon: acting ? Users : Check,
      disabled: !acting || actAs.isPending,
      onSelect: () => go(null, identity.displayName),
    },
    ...(others.length ? [{ separator: true as const, id: 'separator' }] : []),
    ...others.map((workspace) => ({
      id: workspace.id,
      label: workspace.displayName,
      description: t(`common.delegation.${workspace.level}`),
      icon: acting?.id === workspace.id ? Check : ArrowLeftRight,
      disabled: acting?.id === workspace.id || actAs.isPending,
      onSelect: () => go(workspace.id, workspace.displayName),
    })),
  ];

  return (
    <div className="workspace">
      <Menu
        label={t('common.workspace.switch')}
        align="start"
        items={items}
        trigger={(props) => (
          <button
            type="button"
            className="workspace-button"
            data-acting={acting ? '' : undefined}
            aria-label={t('common.workspace.current', { name: current.displayName })}
            {...props}
          >
            <span className="profile-initials" aria-hidden="true">
              {initials(current.displayName)}
            </span>
            <span className="profile-text">
              <span className="t-meta">{acting ? t('common.workspace.actingFor') : t('common.workspace.label')}</span>
              <span className="t-strong">{current.displayName}</span>
            </span>
            <ChevronsUpDown size={16} strokeWidth={1.5} aria-hidden="true" />
          </button>
        )}
      />
    </div>
  );
}

/**
 * Said above every page while the console works in somebody else's workspace, with the way back:
 * nobody should create a service in a colleague's workspace believing it is their own.
 */
export function ActingBanner({ identity }: { identity: Identity }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const actAs = useActAs();
  const acting = identity.actingFor;
  if (!acting) return null;

  return (
    <div className="acting-banner">
      <Note tone="warning" role="status">
        <span className="acting-banner-row">
          <span>
            {t('common.workspace.banner', { name: acting.displayName, level: t(`common.delegation.${acting.level}`) })}
          </span>
          <Button
            variant="secondary"
            loading={actAs.isPending}
            onClick={() =>
              actAs.mutate(null, {
                onSuccess: () => toast.success(t('common.workspace.switched', { name: identity.displayName })),
                onError: (error) => toast.error(describe(error)),
              })
            }
          >
            {t('common.workspace.back')}
          </Button>
        </span>
      </Note>
    </div>
  );
}
