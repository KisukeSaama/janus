import { useMemo, useState } from 'react';
import { Download } from 'lucide-react';

import { useAgentFile, useApplications, useMcpServer } from '../../api';
import { paths } from '../../app/routes';
import { isAdmin, type PageProps } from '../../app/types';
import { Button, CodeBlock, CopyField, ErrorState, Field, Link, Select, Skeleton, useToast } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

import { AGENT_FILE_NAME, downloadFile, estimateTokens } from './agentFile';
import { Bullets, Doc, DocsLayout, Prose, Steps } from './parts';

/**
 * AI coding: the two ways a model meets Janus. The file is for the agent working in a repository;
 * the assistant over MCP works in the console instead, in the name of whoever approved it.
 */
export function DocsAiPage({ identity }: PageProps) {
  const { t } = useI18n();
  const sections = {
    file: { id: 'file', title: t('docs.ai.file.title') },
    assistant: { id: 'assistant', title: t('docs.ai.assistant.title') },
    never: { id: 'never', title: t('docs.ai.never.title') },
  };

  return (
    <DocsLayout title={t('docs.aiTitle')} sections={Object.values(sections)}>
      <Doc section={sections.file}>
        <FileSection />
      </Doc>
      <Doc section={sections.assistant}>
        <AssistantSection administrator={isAdmin(identity)} />
      </Doc>
      <Doc section={sections.never}>
        <Bullets items={[t('docs.ai.never.key'), t('docs.ai.never.secrets'), t('docs.ai.never.stale')]} />
      </Doc>
    </DocsLayout>
  );
}

/**
 * The file, written for one calling service: its id, and the APIs it may call today. Choosing the
 * service is the only question; the content is the server's to write. It is a download rather than
 * a block to copy, because it is a file in the end and must arrive under its name.
 */
function FileSection() {
  const { t, tc, formatNumber } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const applications = useApplications();

  const services = useMemo(() => [...(applications.data ?? [])].sort((a, b) => a.name.localeCompare(b.name)), [applications.data]);
  const [chosen, setChosen] = useState('');
  const service = services.find((s) => s.id === chosen) ?? services[0];

  // Held back until the services have landed, so the sample file is not fetched on the way to the
  // real one. With no service at all, the sample file is the file.
  const agentFile = useAgentFile(service?.id, !applications.isPending);
  const file = agentFile.data;

  return (
    <>
      <p>{t('docs.ai.file.intro')}</p>
      {agentFile.isError && !file ? (
        <ErrorState message={describe(agentFile.error)} onRetry={() => void agentFile.refetch()} retrying={agentFile.isFetching} />
      ) : (
        <div className="docs-file">
          <div className="flex min-w-0 flex-col gap-2">
            {services.length > 1 && (
              <Field label={t('docs.ai.file.service')}>
                <Select value={service?.id ?? ''} onChange={(event) => setChosen(event.target.value)} options={services.map((s) => ({ value: s.id, label: s.name }))} />
              </Field>
            )}
            {file ? (
              <p className="t-meta">
                <code>{file.fileName}</code>
                {services.length === 1 && ` · ${services[0].name}`}
                {' · '}
                {file.apiCount === 0 ? t('docs.ai.file.noApis') : tc('docs.ai.file.apis', file.apiCount)}
                {' · '}
                {t('docs.ai.file.tokens', { tokens: formatNumber(estimateTokens(file.content)) })}
              </p>
            ) : (
              <Skeleton className="h-4 w-60" />
            )}
            {applications.isSuccess && services.length === 0 && <p className="t-meta">{t('docs.ai.file.noService')}</p>}
          </div>
          <Button
            variant="primary"
            icon={Download}
            disabled={!file}
            onClick={() => {
              if (!file) return;
              downloadFile(file.fileName || AGENT_FILE_NAME, file.content);
              toast.success(t('docs.ai.file.downloaded'));
            }}
          >
            {t('docs.ai.file.download')}
          </Button>
        </div>
      )}
      <Steps items={[t('docs.ai.file.step1'), t('docs.ai.file.step2'), t('docs.ai.file.step3')]} />
      <p className="t-muted">{t('docs.ai.file.again')}</p>
    </>
  );
}

/** The assistant let into the console itself, to set up what a person would otherwise click through. */
function AssistantSection({ administrator }: { administrator: boolean }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const server = useMcpServer();

  return (
    <>
      <p>{t('docs.ai.assistant.intro')}</p>
      {server.isError ? (
        <ErrorState message={describe(server.error)} onRetry={() => void server.refetch()} retrying={server.isFetching} />
      ) : server.isPending ? (
        <Skeleton className="h-9 w-full" />
      ) : (
        <>
          <div className="field">
            <span className="field-label">{t('docs.ai.assistant.address')}</span>
            <CopyField value={server.data.url} copyLabel={t('docs.ai.assistant.copyAddress')} />
          </div>
          <h3 className="t-strong">{t('docs.ai.assistant.code')}</h3>
          <CodeBlock code={`claude mcp add --transport http janus ${server.data.url}`} copyLabel={t('docs.ai.assistant.copyCommand')} />
          <p className="t-muted"><Prose>{t('docs.ai.assistant.codeThen')}</Prose></p>
        </>
      )}
      <h3 className="t-strong">{t('docs.ai.assistant.desktop')}</h3>
      <Steps items={[t('docs.ai.assistant.desktop1'), t('docs.ai.assistant.desktop2'), t('docs.ai.assistant.desktop3')]} />
      <h3 className="t-strong">{t('docs.ai.assistant.other')}</h3>
      <p>{t('docs.ai.assistant.otherText')}</p>
      <h3 className="t-strong">{t('docs.ai.assistant.can')}</h3>
      <Bullets
        items={[
          administrator ? t('docs.ai.assistant.canApisAdmin') : t('docs.ai.assistant.canApisUser'),
          t('docs.ai.assistant.canServices'),
          t('docs.ai.assistant.canSecrets'),
          t('docs.ai.assistant.canKeys'),
          t('docs.ai.assistant.canFile'),
        ]}
      />
      <p>
        <Link to={paths.settings('assistants')} className="link">
          {t('docs.ai.assistant.manage')}
        </Link>
      </p>
    </>
  );
}
