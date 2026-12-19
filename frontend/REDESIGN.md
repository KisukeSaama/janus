# Console redesign: the foundation

Phase 1 of the redesign from zero. Authority: `/DESIGN.md` (tokens, sizes, rules), `/PRODUCT.md`,
and the redesign brief. This file is the contract between the foundation and the three page agents.

`legacy-reference/` is the previous console, moved out of `src/`. It is excluded from TypeScript,
ESLint, Vitest, Tailwind and the build. Read it for behaviour and API usage; copy no look, layout or
copy from it. It is deleted at the end.

## Rules for page agents

- Import components from `src/components` only (the index), never from a file inside it.
- No colour, size, radius or spacing outside the tokens. Layout uses Tailwind utilities, whose theme
  is restricted to the tokens (`gap-4` = 16px, `bg-surface`, `text-text-muted`, `border-border`,
  `r-sm` / `r-md` / `r-lg`, breakpoints `md:` = 900px and `lg:` = 1280px). Type uses the classes
  `t-page`, `t-section`, `t-body`, `t-strong`, `t-label`, `t-kpi`, `t-meta`, `t-muted`, `t-code`;
  there are no `text-sm`-style size utilities on purpose.
- Need a class the kit lacks? Add a CSS file inside your own feature folder and import it from your
  page. Do not edit `src/styles/*`, `src/components/*`, `src/app/*`, `src/lib/*`, `common.ts`:
  ask for the change instead, so three agents never touch one file.
- Every screen: `<Page>` + `<PageHeader>`, then the four states (skeleton, `EmptyState`,
  `ErrorState` with retry, success through `useToast().success`).
- One primary button per screen. Accent only on it, the active item and one key figure.
- Every secret or password input is `SecretField` (the guard test fails on any other
  `type="password"`). Tests render with `renderWithProviders` from `src/test/render.tsx`.
- Words shown to the reader: API, Service, Access, Secret, Key. Never activation, connection,
  grant, credential, provider, registry (a test enforces it outside `standalone`).
- `/kit` (dev server only) shows every component in both themes.

## Ownership

| Agent | Owns (and only these) |
|---|---|
| **A** | `src/features/overview/`, `src/features/setup/`, `src/features/access/` (`AccessPanel.tsx`); `src/i18n/{en,fr}/overview.ts`, `setup.ts`, `access.ts` |
| **B** | `src/features/services/` (list + detail), `src/features/apis/` (list + detail); `src/i18n/{en,fr}/services.ts`, `apis.ts` |
| **C** | `src/features/activity/`, `src/features/settings/`, `src/features/docs/`, `src/features/notifications/` (`NotificationsMenu.tsx`); `src/i18n/{en,fr}/activity.ts`, `settings.ts`, `docs.ts` |
| Foundation (frozen) | `src/styles/`, `src/components/`, `src/app/`, `src/lib/`, `src/hooks/`, `src/api/` (extend, never break), `src/i18n/index.tsx`, `src/i18n/{en,fr}/common.ts`, `standalone.ts`, `src/features/standalone/`, `src/features/kit/`, `src/test/` |

B imports `AccessPanel` from A; its props (`open`, `onClose`, `serviceId?`, `apiId?`, `accessId?`)
are fixed in the stub and must not change. Each page keeps its exported name and props
(`PageProps = { identity }`, plus `id` on detail pages and `tab` on Settings): `src/app/Console.tsx`
mounts them and is not edited.

## Routes (`src/app/routes.ts`)

Build addresses with `paths`, move with `navigate(path, { replace? })` or `<Link to>` /
`<LinkButton to>`, read with `useRoute()`, `usePathname()`, `useSearchParams()`.

| Address | Page | `paths` |
|---|---|---|
| `/overview` | Overview | `paths.overview` |
| `/setup` | Setup flow | `paths.setup` |
| `/services`, `/services/:id` | Services list, detail | `paths.services`, `paths.service(id)` |
| `/apis`, `/apis/:id` | APIs list, detail (`:id` = provider id) | `paths.apis`, `paths.api(id)` |
| `/activity[?service=&api=…]` | Activity | `paths.activity(filter?)` |
| `/settings/:tab` | Settings: `accounts`, `assistants`, `deployment` | `paths.settings(tab)` |
| `/docs`, `/docs/ai` | Documentation, AI coding | `paths.docs`, `paths.docsAi` |
| `/kit` | Component kit, dev only | `paths.kit` |
| `/mcp/authorize`, `/enroll[?code=]`, `/credentials/:id/provide` | Standalone, unchanged | `paths.consent`, `paths.enroll`, `paths.provide(id)` |

Redirects (replace, never a blank page): `/` and `/dashboard` → `/overview`; `/connections` →
`/services`; `/connections/:id` → the service of that access (else `/services`);
`/registry/applications` → `/services`; `/registry/credentials`, `/registry/providers` → `/apis`;
`/registry/grants` → `/services`; `/accounts` → `/settings/accounts`; `/deployment` →
`/settings/deployment`; `/settings` → `/settings/accounts`; `/documentation` → `/docs`;
`/documentation/ai-coding`, `/documentation/mcp` → `/docs/ai`; anything unknown → `/overview`.
`settingsTabsFor(role)` gives the tabs an account may open (a user: `assistants` only).

## i18n (`src/i18n`)

- One file per namespace per language: `en/<ns>.ts` and `fr/<ns>.ts`, for `common`, `overview`,
  `setup`, `services`, `apis`, `access`, `activity`, `settings`, `docs`, `standalone`. A key starts
  with its file's name: `services.list.empty` lives in `services.ts`.
- English is the source (`as const`); French is typed `Messages<typeof en>`, so a missing key does
  not compile, and `i18n.test.ts` fails on any key present in one language only, on an empty
  message, and on `{placeholders}` that differ.
- `useI18n()` gives `t(key, params?)`, `tc(key, count, params?)` (reads `key#one` / `key#other`;
  write both, the count is formatted for you), `tEnum(group, value)` (e.g.
  `tEnum('common.authType', api.provider.authType)`), and the formatters `formatDate`,
  `formatDateTime`, `formatTime`, `formatRelative`, `formatNumber`, `formatDuration`.
- `common` already holds: `nav`, `profile`, `role`, `action` (verbs), `state`, `apiState`,
  `serviceState`, `authType`, `access`, `todo`, `time`, `pagination`, `error`. Reuse before adding.
- Outside React (tests, pure helpers): `createTranslator('en')`.

## Components (`src/components`)

| Component | Props | Notes |
|---|---|---|
| `Button` | `variant?: 'primary' \| 'secondary' \| 'ghost' \| 'destructive' \| 'danger'`, `icon?`, `loading?`, `block?`, button props | 36px. Default `secondary`, `type="button"`. `loading` disables and shows a spinner, label unchanged. `danger` (solid) only in a confirm modal. |
| `IconButton` | `icon`, `label`, `variant?: 'ghost' \| 'secondary' \| 'destructive'`, `loading?` | `label` is its name and tooltip. |
| `Link`, `LinkButton` | `to`, `replace?`; LinkButton also `variant?`, `icon?`, `block?` | Client-side navigation. `className="link"` for a text link. |
| `Field` | `label`, `help?`, `error?`, `optional?`, `children` | 12px label above one control; wires id, description and `aria-invalid`. |
| `Input` | input props, `code?` | Inside a `Field`, or with its own `aria-label`. |
| `Select` | `options: {value,label,disabled?}[]`, `placeholder?`, `quiet?`, select props | `quiet` = a filter (label + chevron). |
| `Textarea` | textarea props, `code?` | |
| `Checkbox` | `label`, `help?`, input props | |
| `SecretField` | `label`, `help?`, `error?`, `optional?`, `kind?: 'upstream' \| 'password'`, input props without `value` | Uncontrolled. Pair with `useSecretInput()`; `clear()` on success. |
| `SearchInput` | `value`, `onChange(value)`, `label`, `placeholder` | Leading icon; a specific placeholder. |
| `SegmentedControl` | `label`, `options: {value,label,disabled?}[]`, `value`, `onChange` | Periods, outcomes. Radio group, arrow keys. |
| `FilterTag` | `label`, `onRemove` | An active filter. |
| `Badge` | `tone?: 'neutral' \| 'success' \| 'warning' \| 'danger'` | 20px. Status is always a badge with words. |
| `KpiCard`, `KpiGrid` | `label`, `value`, `delta?`, `accent?`, `loading?` | Max 4 per screen; `accent` on one at most. |
| `Card` | `title?`, `count?`, `actions?`, `flush?`, `footer?` | `flush` for a table. Never a card in a card. |
| `Table` | `label`, `columns: Column<Row>[]`, `rows`, `rowKey`, `onRowClick?`, `compact?`, `loading?`, `skeletonRows?`, `empty?` | `Column`: `key`, `header`, `cell(row)`, `numeric?`, `actions?`, `label?`. Empty cell = muted dash. Scrolls sideways. |
| `Skeleton`, `SkeletonLines` | `className?`; `lines?`, `label?` | Size a `Skeleton` with utilities (`h-5 w-40`). |
| `EmptyState` | `children` (one sentence), `action?` | |
| `ErrorState` | `message?`, `onRetry?`, `retrying?` | `message` from `useErrorMessage()`. |
| `Note` | `tone?`, `role?: 'alert' \| 'status' \| 'note'` | Inline sentence: a form error, a standing warning. |
| `ToastProvider`, `useToast()` | `success(message)`, `error(message)` | Bottom right, 4s. Mounted in `App`. |
| `Modal` | `open`, `onClose`, `title`, `footer?`, `sealed?`, `wide?`, `initialFocus?` | Focus trap, Escape, focus restored. `sealed` while a request is pending. |
| `ConfirmDialog` | `open`, `title`, `children`, `confirmLabel`, `destructive?`, `pending?`, `error?`, `onConfirm`, `onCancel` | The one modal for destructive actions; focus opens on Cancel when `destructive`. |
| `Drawer` | same as `Modal` without `wide` | From the right edge: a row's detail, a long form. |
| `Popover` | `label`, `trigger(props)`, `children(close)`, `align?`, `role?` | Portal + fixed position: never clipped. |
| `Menu` | `label`, `trigger(props)`, `items: MenuItem[]`, `align?` | Item: `id`, `label`, `description?`, `icon?`, `onSelect`, `danger?`, `disabled?`, or `{ separator: true, id }`. |
| `Tabs`, `tabId(id)` | `label`, `tabs: {id,label}[]`, `value`, `onChange` | The panel is yours: `role="tabpanel" aria-labelledby={tabId(value)}`. |
| `Stepper` | `label`, `steps: string[]`, `current` | |
| `CopyField`, `CodeBlock` | `value` / `code`, `copyLabel?` | |
| `DefinitionList` | `items: {term, value}[]` | Read-only facts; empty value = dash. |
| `Disclosure` | `summary`, `defaultOpen?` | "Limits", "Advanced". |
| `Page`, `Section` | `read?` on Page (72ch) | Page = 32px padding, 1280px max, 24px between sections; Section = 16px between cards. |
| `PageHeader` | `title`, `badge?`, `back?: {label,to}`, `action?` | One per page. The notifications bell is added by the shell. |
| `Toolbar`, `ToolbarEnd` | | Search, filters, then the primary action in `ToolbarEnd`. |
| `Pagination` | `page` (0-based), `totalPages`, `total?`, `onChange` | Draws nothing for one page. |
| `Dash`, `isEmpty`, `cx` | | Helpers. |

Layouts in `src/app`: `Shell` (sidebar, top bar under 900px), `StandaloneLayout` +
`StandaloneTitle` (the centred 420px card), `Brand`, `Preferences` (theme + language).

## Helpers (`src/lib`, `src/hooks`)

| Helper | What it gives |
|---|---|
| `domain.ts` `apiState(provider, credential?, now?)` | `'ready' \| 'secretMissing' \| 'expiresSoon' \| 'expired' \| 'waitingSignIn' \| 'requested' \| 'paused'`; with `API_STATE_TONE`, `apiStateLabel(state)` |
| `domain.ts` `buildApis(providers, credentials, grants)` | `Api[]`: `{ id, provider, credential?, state, usedBy }`, by name |
| `domain.ts` `credentialFor(providerId, credentials)`, `needsSecret(provider)`, `credentialInputFor(provider, secret, expiresAt?)` | The account's secret record for an API; the body to save one |
| `domain.ts` `serviceState(service, lastCallAt?)` | `'active' \| 'neverSeen' \| 'paused'`; with `SERVICE_STATE_TONE`, `serviceStateLabel` |
| `domain.ts` `isKeyOld(service, keyRotationDays)`, `awaitsKey(service)`, `accessesOfService`, `accessesOfApi` | |
| `domain.ts` `accessSummary(grant, t, tc)`, `hasLimits(grant)` | Limits in one phrase: `GET, POST · under /v1/orders · 60/min` or `No limits` |
| `todo.ts` `deriveTodo({ services, providers, credentials, grants, keyRotationDays?, lastCallByService? })`, `todoLabel(kind)` | Overview's rows: `{ id, kind, object, objectId, objectName, tone, date?, verb, to }`, most urgent first |
| `format.ts` | `formatDate`, `formatDateTime`, `formatTime`, `formatRelative`, `formatNumber`, `formatDuration` (pure; `useI18n()` binds the locale) |
| `expiry.ts` | `stageOf`, `daysRemaining`, `fromDateInput`, `toDateInput`, `NOTICE_DAYS`, `WARNING_DAYS` |
| `gateway.ts` | `toSlug`, `absolutePath`, `gatewayPath`, `gatewayUrl`, `curlFor`, `probeGateway` (the real test call) |
| `errors.ts` | `useErrorMessage()`, `isAuthError`, `isNotFound` |
| hooks | `useSecretInput`, `useCopy`, `useDismiss`, `useFocusTrap`, `useMediaQuery` (+ `NARROW`) |
| `src/test/render.tsx` | `renderWithProviders`, `Providers`, `answer(status, body)`, `ADMIN`, `USER`, `at(path)` |
