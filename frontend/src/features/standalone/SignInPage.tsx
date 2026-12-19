import { useState, type FormEvent } from 'react';

import { useSignIn } from '../../api';
import { StandaloneLayout, StandaloneTitle } from '../../app/StandaloneLayout';
import { Button, Field, Input, Note, SecretField } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

/**
 * Signing in is a request, and the answer is a cookie the browser keeps and no script can read.
 * Nothing is held here: there is no password in memory to be replayed on the next call.
 */
export function SignInPage() {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const signIn = useSignIn();
  const [error, setError] = useState('');

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const element = e.currentTarget;
    const form = new FormData(element);
    setError('');
    try {
      await signIn.mutateAsync({
        username: String(form.get('username') ?? ''),
        password: String(form.get('password') ?? ''),
      });
      // The console replaces this page, but not necessarily before something else reads it.
      const password = element.elements.namedItem('password');
      if (password instanceof HTMLInputElement) password.value = '';
    } catch (x) {
      // A refused password and an unknown username are the same answer, deliberately.
      const throttled = t('common.error.throttled');
      setError(describe(x) === throttled ? throttled : t('standalone.signIn.rejected'));
    }
  }

  return (
    <StandaloneLayout>
      <StandaloneTitle>{t('standalone.signIn.title')}</StandaloneTitle>
      <form onSubmit={submit} className="stack">
        <Field label={t('standalone.signIn.username')}>
          <Input name="username" autoComplete="username" required autoCapitalize="none" spellCheck={false} />
        </Field>
        {/* Uncontrolled, so the password is never in the markup; a manager may still fill it. */}
        <SecretField label={t('standalone.signIn.password')} name="password" kind="password" autoComplete="current-password" required />
        {error && <Note tone="danger">{error}</Note>}
        <Button type="submit" variant="primary" block loading={signIn.isPending}>
          {t('standalone.signIn.submit')}
        </Button>
      </form>
    </StandaloneLayout>
  );
}
