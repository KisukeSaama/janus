# The console: how it is built

Authority: `/DESIGN.md` (tokens, sizes, rules, and the console map), `/PRODUCT.md`. This file is the
contract every screen follows: where things live and what to reuse before writing anything new.

## Rules

- Import components from `src/components` only (the index), never from a file inside it.
- No colour, size, radius or spacing outside the tokens. Layout uses Tailwind utilities, whose theme
  is restricted to the tokens (`gap-4` = 16px, `bg-surface`, `text-text-muted`, `border-border`,
  `r-sm` / `r-md` / `r-lg`, breakpoints `md:` = 900px and `lg:` = 1280px). Type uses the classes
  `t-page`, `t-section`, `t-body`, `t-strong`, `t-label`, `t-kpi`, `t-meta`, `t-muted`, `t-code`;
  there are no `text-sm`-style size utilities on purpose.
- Need a class the kit lacks? If a second screen could use it, it belongs in the kit
  (`src/components` + `src/styles/kit.css`, shown on `/kit`). If it is truly one screen's, add a CSS
  file in that feature folder and import it from the page. A feature stylesheet must not open with
  `@layer`: a layer first named there is declared after `utilities` and silently wins over every
  utility class. Write plain rules; they sit above the layers, like the kit's.
- Every screen: `<Page>` + `<PageHeader>`, then the four states (skeleton, `EmptyState`,
  `ErrorState` with retry, success through `useToast().success`).
- One primary button per screen. Accent only on it, the active item and one key figure.
- Every secret or password input is `SecretField` (the guard test fails on any other
  `type="password"`). Tests render with `renderWithProviders` from `src/test/render.tsx`.
- Words shown to the reader: API, Service, Access, Secret, Key. Never activation, connection,
  grant, credential, provider, registry, in English or in French, standalone pages included
  (`i18n.test.ts` enforces it on every namespace). Signing in to the console is "sign in"; signing
  in at an API with one's own account is "sign in at {name}" (`common.signIn`).
- The same job uses the same thing: a secret's label comes from `lib/secret.ts`, a state badge from
  `lib/domain.ts`, the verb of an action from `common.todo.verb` / `common.action`, the calls of an
  object from `features/activity/RecentCalls`, a read-only value under a label from `Field readOnly`.
- A cell that names an object links to it. A state that asks for an action carries the action.
- `/kit` (dev server only) shows every component in both themes.

## Routes (`src/app/routes.ts`)

Build addresses with `paths`, move with `navigate(path, { replace? })` or `<Link to>` /
`<LinkButton to>`, read with `useRoute()`, `usePathname()`, `useSearchParams()`.

| Address | Page | `paths` |
|---|---|---|
| `/overview` | Overview | `paths.overview` |
| `/setup[?api=&service=]` | Connect a service to an API, in three steps | `paths.setup` |
| `/services`, `/services/:id` | Services list, detail | `paths.services`, `paths.service(id)` |
| `/apis`, `/apis/:id` | APIs list, detail (`:id` = provider id) | `paths.apis`, `paths.api(id)` |
| `/activity[?tab=&service=&api=&outcome=&period=&q=&page=&entry=]` | Activity: calls, journal | `paths.activity(filter?)` |
| `/settings/:tab` | Settings: `accounts`, `assistants`, `deployment` | `paths.settings(tab)` |
| `/docs`, `/docs/ai` | Documentation, AI coding | `paths.docs`, `paths.docsAi` |
| `/kit` | Component kit, dev only | `paths.kit` |
| `/mcp/authorize`, `/enroll[?code=]`, `/credentials/:id/provide` | Standalone: an assistant asks to act, a service asks for its key, an assistant asks for a secret | `paths.consent`, `paths.enroll`, `paths.provide(id)` |

Redirects (replace, never a blank page): `/` and `/dashboard` → `/overview`; `/connections` →
`/services`; `/connections/:id` → the service of that access (else `/services`);
`/registry/applications` → `/services`; `/registry/credentials`, `/registry/providers` → `/apis`;
`/registry/grants` → `/services`; `/accounts` → `/settings/accounts`; `/deployment` →
`/settings/deployment`; `/settings` → `/settings/accounts`; `/documentation` → `/docs`;
`/documentation/ai-coding`, `/documentation/mcp` → `/docs/ai`; anything unknown → `/overview`.
`settingsTabsFor(role)` gives the tabs an account may open (a user: `assistants` only).

## i18n (`src/i18n`)

- One file per namespace per language: `en/<ns>.ts` and `fr/<ns>.ts`, for `common`, `overview`,
  `setup`, `services`, `apis`, `access`, `activity`, `notifications`, `settings`, `docs`, `standalone`. A key starts
  with its file's name: `services.list.empty` lives in `services.ts`.
- English is the source (`as const`); French is typed `Messages<typeof en>`, so a missing key does
  not compile, and `i18n.test.ts` fails on any key present in one language only, on an empty
  message, and on `{placeholders}` that differ.
- `useI18n()` gives `t(key, params?)`, `tc(key, count, params?)` (reads `key#one` / `key#other`;
  write both, the count is formatted for you), `tEnum(group, value)` (e.g.
  `tEnum('common.authType', api.provider.authType)`), and the formatters `formatDate`,
  `formatDateTime`, `formatTime`, `formatRelative`, `formatNumber`, `formatDuration`.
- `common` already holds: `nav`, `profile`, `role`, `action` (verbs), `state`, `apiState`,
  `serviceState`, `authType`, `access`, `todo` (rows and their verbs), `secret` (what each kind of
  secret is called), `signIn`, `time`, `pagination`, `error`. Reuse before adding.
- Outside React (tests, pure helpers): `createTranslator('en')`.

## Components (`src/components`)

| Component | Props | Notes |
|---|---|---|
| `Button` | `variant?: 'primary' \| 'secondary' \| 'ghost' \| 'destructive' \| 'danger'`, `icon?`, `loading?`, `block?`, button props | 36px. Default `secondary`, `type="button"`. `loading` disables and shows a spinner, label unchanged. `danger` (solid) only in a confirm modal. |
| `IconButton` | `icon`, `label`, `variant?: 'ghost' \| 'secondary' \| 'destructive'`, `loading?` | `label` is its name and tooltip. |
| `Link`, `LinkButton` | `to`, `replace?`; LinkButton also `variant?`, `icon?`, `block?` | Client-side navigation. `className="link"` for a text link. |
| `Field` | `label`, `help?`, `error?`, `optional?`, `readOnly?`, `children` | 12px label above one control; wires id, description and `aria-invalid`. `readOnly` labels a value that is shown, not typed (a `CopyField`, a code): a named group, no `<label>`. |
| `Input` | input props, `code?` | Inside a `Field`, or with its own `aria-label`. |
| `Select` | `options: {value,label,disabled?}[]`, `placeholder?`, `quiet?`, select props | `quiet` = a filter (label + chevron). |
| `Textarea` | textarea props, `code?` | |
| `Checkbox` | `label`, `help?`, input props | |
| `SecretField` | `label`, `help?`, `error?`, `optional?`, `kind?: 'upstream' \| 'password'`, input props without `value` | Uncontrolled. Pair with `useSecretInput()`; `clear()` on success. |
| `SearchInput` | `value`, `onChange(value)`, `label`, `placeholder`, `block?` | Leading icon; a specific placeholder. `block` fills the width, outside a toolbar. |
| `RadioList` | `label`, `name`, `options: {value,title,meta?,badge?}[]`, `value`, `onChange` | Pick one object from a short list: a row per option, its state as a badge. |
| `SegmentedControl` | `label`, `options: {value,label,disabled?}[]`, `value`, `onChange` | Periods, outcomes. Radio group, arrow keys. |
| `FilterTag` | `label`, `onRemove` | An active filter. |
| `Badge` | `tone?: 'neutral' \| 'success' \| 'warning' \| 'danger'` | 20px. Status is always a badge with words. |
| `KpiCard`, `KpiGrid` | `label`, `value`, `delta?`, `accent?`, `loading?` | Max 4 per screen; `accent` on one at most. |
| `Card` | `title?`, `count?`, `actions?`, `flush?`, `footer?` | `flush` for a table. Never a card in a card. |
| `Table` | `label`, `columns: Column<Row>[]`, `rows`, `rowKey`, `onRowClick?`, `compact?`, `loading?`, `skeletonRows?`, `empty?` | `Column`: `key`, `header`, `cell(row)`, `numeric?`, `actions?`, `label?`. Empty cell = muted dash (the cell itself must return null/false: a component that renders nothing is not empty); an empty `actions` cell draws nothing. Scrolls sideways. |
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
| `domain.ts` `serviceState(service)` (reads `service.lastCallAt`) | `'active' \| 'neverSeen' \| 'paused'`; with `SERVICE_STATE_TONE`, `serviceStateLabel` |
| `domain.ts` `isKeyOld(service, keyRotationDays)`, `awaitsKey(service)`, `accessesOfService`, `accessesOfApi` | |
| `domain.ts` `accessSummary(grant, t, tc)`, `hasLimits(grant)` | Limits in one phrase: `GET, POST · under /v1/orders · 60/min` or `No limits` |
| `todo.ts` `deriveTodo({ services, providers, credentials, grants, keyRotationDays?, enrollments? })`, `todoLabel(kind)` | Overview's rows: `{ id, kind, object, objectId, objectName, tone, date?, verb, to }`, most urgent first |
| `secret.ts` `secretLabel(authType)`, `secretPlaceholder(authType)`, `holdsSecret(credential)`, `lacksSecret(provider, credential)`, `signInNeedsClient(provider)`, `AUTH_TYPES` | What a secret is called and whether the account still owes one |
| `features/activity/RecentCalls` (`scope: {service} \| {api}`, `other`), `features/activity/parts` (`EventTime`, `LastCall`, `Outcome`, `RequestLine`) | The last calls of one object, and the cells every list of calls shares |
| `format.ts` | `formatDate`, `formatDateTime`, `formatTime`, `formatRelative`, `formatNumber`, `formatDuration` (pure; `useI18n()` binds the locale) |
| `expiry.ts` | `stageOf`, `daysRemaining`, `fromDateInput`, `toDateInput`, `NOTICE_DAYS`, `WARNING_DAYS` |
| `gateway.ts` | `toSlug`, `absolutePath`, `gatewayPath`, `gatewayUrl`, `curlFor`, `probeGateway` (the real test call) |
| `errors.ts` | `useErrorMessage()`, `isAuthError`, `isNotFound` |
| hooks | `useSecretInput`, `useCopy`, `useDismiss`, `useFocusTrap`, `useMediaQuery` (+ `NARROW`) |
| `src/test/render.tsx` | `renderWithProviders`, `Providers`, `answer(status, body)`, `ADMIN`, `USER`, `at(path)` |
| `src/test/fixtures.ts` | The one set of records tests share (`ORDERS`, `BILLING`, `REPORTS`, `STRIPE`, `GITHUB`, …), builders (`service()`, `provider()`, `secret()`, `access()`, `page()`), and `backend(data?, routes?)`: a stand-in server that answers every read in the shape the real one does and records writes |
