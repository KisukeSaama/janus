import { Fragment, type ReactNode } from 'react';

import { paths, usePathname } from '../../app/routes';
import { Card, CodeBlock, Link, Page, PageHeader } from '../../components';
import { useI18n } from '../../i18n';

import './docs.css';

/**
 * Turns `backticked` spans into monospace. The dictionary marks what is matched literally (a
 * header, a path, a status) and stays plain strings, so a translation cannot break the markup.
 */
export function Prose({ children }: { children: string }) {
  return children.split('`').map((part, index) => (index % 2 === 1 ? <code key={index}>{part}</code> : <Fragment key={index}>{part}</Fragment>));
}

export type DocSection = { id: string; title: string };

/**
 * The frame of both documentation pages: the sub-navigation on the left (the two pages, and the
 * sections of the one being read), the text on the right at a reading measure.
 */
export function DocsLayout({ title, sections, children }: { title: string; sections: DocSection[]; children: ReactNode }) {
  const { t } = useI18n();
  const pathname = usePathname();
  const pages = [
    { to: paths.docs, label: t('docs.nav.guide') },
    { to: paths.docsAi, label: t('docs.nav.ai') },
  ];

  return (
    <Page>
      <PageHeader title={title} />
      <div className="docs">
        <nav className="docs-nav" aria-label={t('docs.nav.label')}>
          {pages.map((page) => {
            const current = pathname === page.to;
            return (
              <Fragment key={page.to}>
                <Link to={page.to} aria-current={current ? 'page' : undefined}>
                  {page.label}
                </Link>
                {current && (
                  <ul className="docs-nav-sections">
                    {sections.map((section) => (
                      <li key={section.id}>
                        <a href={`#${section.id}`}>{section.title}</a>
                      </li>
                    ))}
                  </ul>
                )}
              </Fragment>
            );
          })}
        </nav>
        <div className="docs-body">{children}</div>
      </div>
    </Page>
  );
}

/** One section of a page: a card with its title, and the anchor the sub-navigation points at. */
export function Doc({ section, children }: { section: DocSection; children: ReactNode }) {
  return (
    <div id={section.id} className="docs-anchor">
      <Card title={section.title}>
        <div className="docs-prose">{children}</div>
      </Card>
    </div>
  );
}

export function Steps({ items }: { items: string[] }) {
  return (
    <ol className="docs-steps">
      {items.map((item) => (
        <li key={item}><Prose>{item}</Prose></li>
      ))}
    </ol>
  );
}

export function Bullets({ items }: { items: string[] }) {
  return (
    <ul className="docs-list">
      {items.map((item) => (
        <li key={item}><Prose>{item}</Prose></li>
      ))}
    </ul>
  );
}

/** A reference list: the literal on the left, what it means on the right. */
export function Terms({ items }: { items: { term: string; note: string }[] }) {
  return (
    <dl className="docs-terms">
      {items.map((item) => (
        <Fragment key={item.term}>
          <dt>{item.term}</dt>
          <dd><Prose>{item.note}</Prose></dd>
        </Fragment>
      ))}
    </dl>
  );
}

/** A block of code under the name of the file or tool it belongs to. */
export function Sample({ file, code, copyLabel }: { file?: string; code: string; copyLabel: string }) {
  return (
    <div className="flex flex-col gap-1">
      {file && <code className="docs-caption">{file}</code>}
      <CodeBlock code={code} copyLabel={copyLabel} />
    </div>
  );
}
