import { useEffect, useRef, useState } from 'react';

import { useStartAuthorization, type Application, type Credential, type Provider } from '../../api';
import { leaveFor, paths } from '../../app/routes';
import { Button, CodeBlock, CopyField, Field, Input, Link, Note } from '../../components';
import { useI18n } from '../../i18n';
import { awaitsKey } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { curlFor, gatewayUrl, probeGateway, type ProbeResult } from '../../lib/gateway';

import { signInHost } from './draft';

/** What the flow ended with: the two objects, and the key when one was issued. */
export type Connected = {
  service: Application;
  api: Provider;
  /** The secret record the access uses: it says whether a sign-in is still owed. */
  held: Credential;
  /** Present only for a service this flow created: Janus keeps a hash, so this is its one showing. */
  apiKey?: string;
};

/** Step 3: what the service is given, and one real call that proves it works. */
export function ReadyStep({ connected }: { connected: Connected }) {
  const { t, formatDuration } = useI18n();
  const describe = useErrorMessage();
  const { service, api, held, apiKey } = connected;
  const sentence = useRef<HTMLParagraphElement>(null);
  const authorize = useStartAuthorization();
  const [path, setPath] = useState('/');
  const [sending, setSending] = useState(false);
  const [result, setResult] = useState<ProbeResult | null>(null);
  const [signInError, setSignInError] = useState('');

  // The button that brought the reader here is gone: focus lands on the sentence that says what happened.
  useEffect(() => sentence.current?.focus(), []);

  const owesSignIn = held.awaitingAuthorization || held.status === 'awaiting_connection';

  async function send() {
    if (!apiKey) return;
    setSending(true);
    setResult(await probeGateway(api.slug, path, service.id, apiKey));
    setSending(false);
  }

  async function signIn() {
    setSignInError('');
    try {
      const started = await authorize.mutateAsync(held.id);
      leaveFor(started.authorizationUrl);
    } catch (x) {
      setSignInError(describe(x));
    }
  }

  return (
    <>
      <p ref={sentence} tabIndex={-1} className="t-strong">
        {t('setup.ready.done', { service: service.name, api: api.name })}
      </p>

      <Field label={t('setup.ready.url')}>
        <CopyField value={gatewayUrl(api.slug)} copyLabel={t('setup.ready.copyUrl')} />
      </Field>

      {apiKey ? (
        <Field label={t('setup.ready.key')} help={t('setup.ready.keyHelp')}>
          <CopyField value={apiKey} copyLabel={t('setup.ready.copyKey')} />
        </Field>
      ) : (
        <Note role="note">
          {t(awaitsKey(service) ? 'setup.ready.keyCollected' : 'setup.ready.keyKept', { service: service.name })}{' '}
          <Link to={paths.service(service.id)} className="link">
            {t('setup.ready.openService')}
          </Link>
        </Note>
      )}

      <Field label={t('setup.ready.sample')}>
        <CodeBlock code={curlFor(api.slug, path, service.id, apiKey ?? '$JANUS_API_KEY')} copyLabel={t('setup.ready.copySample')} />
      </Field>

      {owesSignIn && (
        <Note tone="warning" role="note">
          <div className="flex flex-col items-start gap-2">
            {t('setup.api.waitingSignIn', { api: api.name })}
            <Button onClick={() => void signIn()} loading={authorize.isPending}>
              {t('setup.api.signInAt', { host: signInHost(api) })}
            </Button>
          </div>
        </Note>
      )}
      {signInError && (
        <Note tone="danger" role="alert">
          {signInError}
        </Note>
      )}

      {apiKey && (
        <>
          <div className="flex flex-wrap items-end gap-2">
            <Field label={t('setup.ready.path')} className="flex-1">
              <Input code autoComplete="off" spellCheck={false} value={path} onChange={(e) => setPath(e.target.value)} />
            </Field>
            <Button onClick={() => void send()} loading={sending}>
              {t('setup.ready.test')}
            </Button>
          </div>
          {result && <Verdict result={result} api={api.name} time={formatDuration(result.millis)} />}
        </>
      )}
    </>
  );
}

/**
 * Who answered, which is not the same as whether it worked: Janus refusing, the API refusing and
 * the API answering are three different things to go and look at.
 */
function Verdict({ result, api, time }: { result: ProbeResult; api: string; time: string }) {
  const { t } = useI18n();
  if (result.verdict === 'unreachable') {
    return (
      <Note tone="danger" role="status">
        {t('setup.ready.unreachable')}
      </Note>
    );
  }
  if (result.verdict === 'refused') {
    return (
      <Note tone="danger" role="status">
        {t('setup.ready.refused')} {result.detail}
      </Note>
    );
  }
  if (result.status >= 400) {
    return (
      <Note tone="warning" role="status">
        {t('setup.ready.upstream', { api, status: result.status })}
      </Note>
    );
  }
  return (
    <Note tone="success" role="status">
      {t('setup.ready.answered', { api, status: result.status, time })}
    </Note>
  );
}
