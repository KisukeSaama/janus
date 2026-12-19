import { SegmentedControl } from '../components';
import { LOCALE_NAMES, LOCALES, useI18n, type Locale } from '../i18n';
import { THEME_CHOICES, useTheme, type ThemeChoice } from '../theme';

/** Theme and language: the two things about the console that belong to the reader. */
export function Preferences() {
  const { t, locale, setLocale } = useI18n();
  const { choice, setChoice } = useTheme();

  const themeLabel: Record<ThemeChoice, string> = {
    system: t('common.profile.themeSystem'),
    light: t('common.profile.themeLight'),
    dark: t('common.profile.themeDark'),
  };

  return (
    <div className="stack p-3">
      <div className="field">
        <span className="field-label">{t('common.profile.theme')}</span>
        <SegmentedControl
          label={t('common.profile.theme')}
          value={choice}
          onChange={setChoice}
          options={THEME_CHOICES.map((value) => ({ value, label: themeLabel[value] }))}
        />
      </div>
      <div className="field">
        <span className="field-label">{t('common.profile.language')}</span>
        <SegmentedControl<Locale>
          label={t('common.profile.language')}
          value={locale}
          onChange={setLocale}
          options={LOCALES.map((value) => ({ value, label: LOCALE_NAMES[value] }))}
        />
      </div>
    </div>
  );
}
