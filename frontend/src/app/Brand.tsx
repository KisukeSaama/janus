import { paths } from './routes';
import { Link } from '../components';
import { useI18n } from '../i18n';

/** Two uprights of unequal height: a threshold, half open. The one place the accent is a mark. */
export function Mark({ size = 20 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <rect x="2" y="1" width="4" height="14" rx="1" className="brand-mark-lead" />
      <rect x="9" y="4" width="4" height="11" rx="1" className="brand-mark-trail" />
    </svg>
  );
}

/** The logo. Inside the console it is the way back to Overview; on a standalone page it is not a link. */
export function Brand({ link = true }: { link?: boolean }) {
  const { t } = useI18n();
  const content = (
    <>
      <Mark />
      {t('common.product')}
    </>
  );
  if (!link) return <span className="brand">{content}</span>;
  return (
    <Link to={paths.overview} className="brand" aria-label={t('common.nav.home')}>
      {content}
    </Link>
  );
}
