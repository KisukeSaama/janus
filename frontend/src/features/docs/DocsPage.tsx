import { useMemo, useState } from 'react';

import { useGrants, useProviders } from '../../api';
import type { PageProps } from '../../app/types';
import { Field, SegmentedControl, Select } from '../../components';
import { useI18n } from '../../i18n';

import { Bullets, Doc, DocsLayout, Prose, Sample, Steps, Terms } from './parts';
import { enrolSamples, PLACEHOLDER, samples, tokenSample, type SampleContext } from './samples';

/**
 * How to call an API through Janus: a quick reference for whoever writes the service that calls.
 * One page, because a guide split in eight is a guide nobody finishes; the sub-navigation leads to
 * the question the reader came with.
 *
 * The examples are built from an access that exists here, so they are copied and run rather than
 * adapted. The one value never printed is the key.
 */
export function DocsPage(_props: PageProps) {
  const { t } = useI18n();
  const section = (id: 'call' | 'headers' | 'key' | 'tokens' | 'errors' | 'limits') => ({ id, title: t(`docs.${id}.title`) });
  const sections = {
    call: section('call'),
    headers: section('headers'),
    key: section('key'),
    tokens: section('tokens'),
    errors: section('errors'),
    limits: section('limits'),
  };

  // The lists every other screen already holds. Failing to load them costs the examples their real
  // values, never the page: it then reads with sample ones.
  const accesses = useGrants();
  const providers = useProviders();

  const choices = useMemo(() => {
    const slugs = new Map((providers.data ?? []).map((provider) => [provider.id, provider.slug]));
    return (accesses.data ?? [])
      .filter((access) => slugs.has(access.providerId))
      .map((access) => ({ id: access.id, service: access.applicationName, api: access.providerName, serviceId: access.applicationId, slug: slugs.get(access.providerId) as string }))
      .sort((a, b) => a.service.localeCompare(b.service) || a.api.localeCompare(b.api));
  }, [accesses.data, providers.data]);

  const [chosen, setChosen] = useState('');
  const choice = choices.find((c) => c.id === chosen) ?? choices[0];
  const ctx: SampleContext = choice ? { origin: window.location.origin, slug: choice.slug, applicationId: choice.serviceId, path: PLACEHOLDER.path } : PLACEHOLDER;

  const languages = samples(ctx);
  const [language, setLanguage] = useState(languages[0].id);
  const sample = languages.find((l) => l.id === language) ?? languages[0];
  const enrol = enrolSamples(ctx);
  const copy = t('docs.call.copy');

  return (
    <DocsLayout title={t('docs.title')} sections={Object.values(sections)}>
      <Doc section={sections.call}>
        <Steps items={[t('docs.call.step1'), t('docs.call.step2'), t('docs.call.step3')]} />
        <div className="flex flex-wrap items-end gap-4">
          {choices.length > 1 && (
            <Field label={t('docs.examples.label')}>
              <Select
                value={choice?.id ?? ''}
                onChange={(event) => setChosen(event.target.value)}
                options={choices.map((c) => ({ value: c.id, label: t('docs.examples.option', { service: c.service, api: c.api }) }))}
              />
            </Field>
          )}
          <div className="docs-scroll">
            <SegmentedControl label={t('docs.call.language')} options={languages.map((l) => ({ value: l.id, label: l.label }))} value={sample.id} onChange={setLanguage} />
          </div>
        </div>
        {choices.length === 0 && !accesses.isPending && <p className="t-meta">{t('docs.examples.none')}</p>}
        {sample.snippets.map((snippet) => (
          <Sample key={snippet.file} file={snippet.file} code={snippet.code} copyLabel={`${copy}: ${snippet.file}`} />
        ))}
        <p className="t-muted"><Prose>{t('docs.call.note')}</Prose></p>
      </Doc>

      <Doc section={sections.headers}>
        <h3 className="t-strong">{t('docs.headers.send')}</h3>
        <Terms
          items={[
            { term: 'X-Janus-Application-Id', note: t('docs.headers.appId') },
            { term: 'X-Janus-Api-Key', note: t('docs.headers.apiKey') },
            { term: 'Authorization: Bearer', note: t('docs.headers.bearer') },
            { term: 'X-Janus-Identity', note: t('docs.headers.identityRequest') },
          ]}
        />
        <h3 className="t-strong">{t('docs.headers.receive')}</h3>
        <Terms
          items={[
            { term: 'X-Janus-Correlation-Id', note: t('docs.headers.correlation') },
            { term: 'X-Janus-Cache', note: t('docs.headers.cache') },
            { term: 'Age', note: t('docs.headers.age') },
            { term: 'X-Janus-Identity', note: t('docs.headers.identity') },
            { term: 'X-Janus-RateLimit-Limit, -Remaining, -Reset', note: t('docs.headers.rateLimit') },
            { term: 'Retry-After', note: t('docs.headers.retryAfter') },
            { term: 'X-Janus-Upstream-Attempts', note: t('docs.headers.attempts') },
            { term: 'X-Janus-Transform', note: t('docs.headers.transform') },
            { term: 'X-Janus-GraphQL-Errors', note: t('docs.headers.graphqlErrors') },
          ]}
        />
        <p className="t-muted"><Prose>{t('docs.headers.stripped')}</Prose></p>
      </Doc>

      <Doc section={sections.key}>
        <p>{t('docs.key.intro')}</p>
        <Steps items={[t('docs.key.step1'), t('docs.key.step2'), t('docs.key.step3'), t('docs.key.step4')]} />
        <Sample file={t('docs.key.request')} code={enrol.ask.code} copyLabel={`${copy}: ${t('docs.key.request')}`} />
        <Sample file={t('docs.key.poll')} code={enrol.poll.code} copyLabel={`${copy}: ${t('docs.key.poll')}`} />
        <p className="t-muted"><Prose>{t('docs.key.errors')}</Prose></p>
        <p className="t-muted">{t('docs.key.manual')}</p>
      </Doc>

      <Doc section={sections.tokens}>
        <p>{t('docs.tokens.intro')}</p>
        <Sample code={tokenSample(ctx).code} copyLabel={`${copy}: ${t('docs.tokens.title')}`} />
        <Bullets items={[t('docs.tokens.life'), t('docs.tokens.browser'), t('docs.tokens.refused')]} />
      </Doc>

      <Doc section={sections.errors}>
        <p><Prose>{t('docs.errors.intro')}</Prose></p>
        <Terms
          items={[
            { term: '400', note: t('docs.errors.s400') },
            { term: '401', note: t('docs.errors.s401') },
            { term: '403', note: t('docs.errors.s403') },
            { term: '404', note: t('docs.errors.s404') },
            { term: '405', note: t('docs.errors.s405') },
            { term: '413', note: t('docs.errors.s413') },
            { term: '429', note: t('docs.errors.s429') },
            { term: '502', note: t('docs.errors.s502') },
          ]}
        />
      </Doc>

      <Doc section={sections.limits}>
        <Bullets
          items={[
            t('docs.limits.methods'),
            t('docs.limits.bodies'),
            t('docs.limits.timeout'),
            t('docs.limits.retries'),
            t('docs.limits.rate'),
            t('docs.limits.graphql'),
            t('docs.limits.environments'),
          ]}
        />
      </Doc>
    </DocsLayout>
  );
}
