import { useState, type ReactNode } from 'react';
import { KeyRound, MoreHorizontal, Pause, Pencil, Plus, RotateCw, Trash2 } from 'lucide-react';

import {
  Badge,
  Button,
  Card,
  Checkbox,
  CodeBlock,
  ConfirmDialog,
  CopyField,
  DefinitionList,
  Disclosure,
  Drawer,
  EmptyState,
  ErrorState,
  Field,
  FilterTag,
  IconButton,
  Input,
  KpiCard,
  KpiGrid,
  LinkButton,
  Menu,
  Modal,
  Note,
  Page,
  PageHeader,
  Pagination,
  RadioList,
  SearchInput,
  SecretField,
  Section,
  SegmentedControl,
  Select,
  Skeleton,
  SkeletonLines,
  Stepper,
  Table,
  Tabs,
  Textarea,
  Toolbar,
  ToolbarEnd,
  useToast,
  type Column,
} from '../../components';

/**
 * Development only (`/kit`): every component of the kit, with realistic data, drawn once in each
 * theme. Not translated, not in the production bundle. What a page agent looks at before writing a
 * screen, and what gets screenshotted when the kit changes.
 */

type Row = { id: string; name: string; state: 'Active' | 'Never seen' | 'Paused'; apis: number; lastCall: string | null; calls: number };

const ROWS: Row[] = [
  { id: '1', name: 'billing-worker', state: 'Active', apis: 3, lastCall: '2 minutes ago', calls: 12480 },
  { id: '2', name: 'newsletter-cron', state: 'Active', apis: 1, lastCall: '3 hours ago', calls: 96 },
  { id: '3', name: 'media-indexer', state: 'Never seen', apis: 2, lastCall: null, calls: 0 },
  { id: '4', name: 'legacy-importer', state: 'Paused', apis: 0, lastCall: '14 Oct 2026', calls: 1502 },
];

const TONE = { Active: 'success', 'Never seen': 'neutral', Paused: 'neutral' } as const;

function Gallery() {
  const toast = useToast();
  const [search, setSearch] = useState('');
  const [picked, setPicked] = useState('stripe');
  const [period, setPeriod] = useState<'24h' | '7d' | '30d'>('24h');
  const [tab, setTab] = useState<'accounts' | 'assistants' | 'deployment'>('accounts');
  const [page, setPage] = useState(0);
  const [modal, setModal] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [clicked, setClicked] = useState('');

  const columns: Column<Row>[] = [
    { key: 'name', header: 'Name', cell: (row) => <span className="t-strong">{row.name}</span> },
    { key: 'state', header: 'State', cell: (row) => <Badge tone={TONE[row.state]}>{row.state}</Badge> },
    { key: 'apis', header: 'APIs', numeric: true, cell: (row) => row.apis },
    { key: 'last', header: 'Last call', cell: (row) => row.lastCall },
    { key: 'calls', header: 'Calls 24h', numeric: true, cell: (row) => row.calls.toLocaleString('en') },
    {
      key: 'actions',
      header: '',
      label: 'Actions',
      actions: true,
      cell: (row) => (
        <Menu
          label={`Actions for ${row.name}`}
          trigger={(props) => <IconButton icon={MoreHorizontal} label="More actions" {...props} />}
          items={[
            { id: 'rename', label: 'Rename', icon: Pencil, onSelect: () => undefined },
            { id: 'pause', label: 'Pause', description: 'Calls are refused until resumed', icon: Pause, onSelect: () => undefined },
            { id: 'rotate', label: 'Rotate key', icon: RotateCw, onSelect: () => undefined },
            { separator: true, id: 'sep' },
            { id: 'delete', label: 'Delete', icon: Trash2, danger: true, onSelect: () => setConfirm(true) },
          ]}
        />
      ),
    },
  ];

  return (
    <>
      <Section>
        <KpiGrid>
          <KpiCard label="Services" value="12" />
          <KpiCard label="APIs" value="7" />
          <KpiCard label="Calls 24h" value="48,213" accent delta={<Badge tone="success">+4.2%</Badge>} />
          <KpiCard label="Failed 24h" value="31" loading />
        </KpiGrid>
      </Section>

      <Section>
        <Toolbar>
          <SearchInput value={search} onChange={setSearch} label="Search services" placeholder="Search services by name" />
          <Select quiet aria-label="State" placeholder="All states" options={[{ value: 'active', label: 'Active' }, { value: 'paused', label: 'Paused' }]} />
          <SegmentedControl
            label="Period"
            value={period}
            onChange={setPeriod}
            options={[
              { value: '24h', label: '24 h' },
              { value: '7d', label: '7 days' },
              { value: '30d', label: '30 days' },
            ]}
          />
          <FilterTag label="API: Stripe" onRemove={() => undefined} />
          <ToolbarEnd>
            <Button variant="primary" icon={Plus}>
              New service
            </Button>
          </ToolbarEnd>
        </Toolbar>
        <Card title="Services" count={ROWS.length} flush footer={<Pagination page={page} totalPages={3} total={52} onChange={setPage} />}>
          <Table label="Services" columns={columns} rows={ROWS} rowKey={(row) => row.id} onRowClick={(row) => setClicked(row.name)} />
        </Card>
        {clicked && <p className="t-meta">Row clicked: {clicked}</p>}
        <div className="grid gap-4 md:grid-cols-3">
          <Card title="Loading" flush>
            <Table label="Loading" columns={columns.slice(0, 3)} rows={[]} rowKey={(row) => row.id} loading skeletonRows={3} />
          </Card>
          <Card title="Empty" count={0} flush>
            <Table
              label="Empty"
              columns={columns.slice(0, 3)}
              rows={[]}
              rowKey={(row) => row.id}
              empty={<EmptyState action={<Button variant="primary">Connect a service</Button>}>Connect a first service to see it here.</EmptyState>}
            />
          </Card>
          <Card title="Error" flush>
            <ErrorState onRetry={() => undefined} />
          </Card>
        </div>
      </Section>

      <Section>
        <div className="grid gap-4 md:grid-cols-2">
          <Card title="Buttons">
            <div className="stack">
              <div className="flex flex-wrap gap-2">
                <Button variant="primary">Save</Button>
                <Button>Cancel</Button>
                <Button variant="ghost">Skip</Button>
                <Button variant="destructive">Delete</Button>
                <Button variant="danger">Delete service</Button>
              </div>
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" icon={Plus}>
                  Add an API
                </Button>
                <Button icon={RotateCw}>Rotate key</Button>
                <IconButton icon={Pencil} label="Edit" />
                <IconButton icon={Trash2} label="Delete" variant="secondary" />
                <LinkButton to="/kit">Link button</LinkButton>
              </div>
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" loading>
                  Saving
                </Button>
                <Button loading>Working</Button>
                <Button variant="primary" disabled>
                  Disabled
                </Button>
                <Button disabled>Disabled</Button>
                <IconButton icon={Pencil} label="Edit" disabled />
              </div>
              <div className="flex flex-wrap gap-2">
                <Badge>Neutral</Badge>
                <Badge tone="success">Ready</Badge>
                <Badge tone="warning">Expires soon</Badge>
                <Badge tone="danger">Expired</Badge>
              </div>
              <div className="flex flex-wrap gap-2">
                <Button onClick={() => toast.success('Service renamed')}>Show a toast</Button>
                <Button onClick={() => setModal(true)}>Open a modal</Button>
                <Button onClick={() => setDrawer(true)}>Open a drawer</Button>
                <Button variant="destructive" onClick={() => setConfirm(true)}>
                  Confirm a deletion
                </Button>
              </div>
            </div>
          </Card>

          <Card title="Fields">
            <div className="stack">
              <Field label="Name">
                <Input defaultValue="billing-worker" />
              </Field>
              <Field label="Base URL" help="Where Janus forwards calls. HTTPS only.">
                <Input code placeholder="https://api.stripe.com" />
              </Field>
              <Field label="Path prefix" error="Must start with a slash." optional>
                <Input code defaultValue="v1/orders" />
              </Field>
              <Field label="Auth type">
                <Select options={[{ value: 'bearer', label: 'Bearer token' }, { value: 'header', label: 'Key in a header' }]} />
              </Field>
              <SecretField label="Secret" help="Never shown again once saved." placeholder="sk_live_…" />
              <Field label="Allowed origins" help="One per line. Empty allows any.">
                <Textarea code defaultValue={'https://app.example.net\nhttps://admin.example.net'} />
              </Field>
              <Field label="Disabled">
                <Input disabled defaultValue="cannot be edited" />
              </Field>
              <Checkbox label="Let it act as the signed-in account" help="Off: it calls as the service only." defaultChecked />
              <Checkbox label="Disabled option" disabled />
              <SearchInput block value={search} onChange={setSearch} label="Search the catalogue" placeholder="Search an API by name" />
              <RadioList
                label="APIs"
                name="kit-api"
                value={picked}
                onChange={setPicked}
                options={[
                  { value: 'stripe', title: 'Stripe', meta: '/gateway/stripe', badge: <Badge tone="success">Ready</Badge> },
                  { value: 'github', title: 'GitHub', meta: '/gateway/github', badge: <Badge tone="warning">Secret missing</Badge> },
                ]}
              />
              <Disclosure summary="Limits">
                <Field label="Calls per minute" optional>
                  <Input inputMode="numeric" placeholder="60" />
                </Field>
              </Disclosure>
            </div>
          </Card>
        </div>
      </Section>

      <Section>
        <div className="grid gap-4 md:grid-cols-2">
          <Card title="Navigation and progress">
            <div className="stack">
              <Tabs
                label="Settings"
                value={tab}
                onChange={setTab}
                tabs={[
                  { id: 'accounts', label: 'Accounts' },
                  { id: 'assistants', label: 'Assistants' },
                  { id: 'deployment', label: 'Deployment' },
                ]}
              />
              <Stepper label="Setup" steps={['API', 'Service', 'Ready']} current={1} />
              <Note>Calls from this computer only.</Note>
              <Note tone="warning">This service already has a key. Approving replaces it.</Note>
              <Note tone="danger">The secret was refused: it must be username:password.</Note>
              <Note tone="success">Stripe has its secret.</Note>
              <SkeletonLines />
              <Skeleton className="h-9 w-40" />
            </div>
          </Card>
          <Card title="Copy and code" actions={<Button icon={KeyRound}>Rotate</Button>}>
            <div className="stack">
              <Field readOnly label="Gateway URL">
                <CopyField value="https://janus.example.net/gateway/stripe" />
              </Field>
              <CodeBlock
                code={'curl https://janus.example.net/gateway/stripe/v1/charges \\\n  -H "X-Janus-Application-Id: 6f1c2d3e-0000-4000-8000-000000000001" \\\n  -H "X-Janus-Api-Key: $JANUS_KEY"'}
              />
              <DefinitionList
                items={[
                  { term: 'Key age', value: '42 days' },
                  { term: 'Last used', value: '2 minutes ago' },
                  { term: 'Allowed origins', value: null },
                ]}
              />
            </div>
          </Card>
        </div>
      </Section>

      <Modal
        open={modal}
        onClose={() => setModal(false)}
        title="Rename service"
        footer={
          <>
            <Button onClick={() => setModal(false)}>Cancel</Button>
            <Button variant="primary" onClick={() => setModal(false)}>
              Save
            </Button>
          </>
        }
      >
        <Field label="Name">
          <Input defaultValue="billing-worker" />
        </Field>
      </Modal>
      <Drawer open={drawer} onClose={() => setDrawer(false)} title="Call detail">
        <DefinitionList
          items={[
            { term: 'Time', value: '19 Dec 2026, 09:41' },
            { term: 'Service', value: 'billing-worker' },
            { term: 'API', value: 'Stripe' },
            { term: 'Request', value: <code>GET /v1/charges</code> },
            { term: 'Status', value: <Badge tone="success">200</Badge> },
            { term: 'Duration', value: '84 ms' },
          ]}
        />
      </Drawer>
      <ConfirmDialog
        open={confirm}
        title="Delete billing-worker?"
        confirmLabel="Delete service"
        destructive
        onConfirm={() => setConfirm(false)}
        onCancel={() => setConfirm(false)}
      >
        Its key stops working immediately and its 3 accesses are removed. This cannot be undone.
      </ConfirmDialog>
    </>
  );
}

function Themed({ theme, children }: { theme: 'light' | 'dark'; children: ReactNode }) {
  return (
    <div data-theme={theme} className="r-md border border-border bg-canvas p-6 text-text">
      <div className="flex flex-col gap-6">
        <h2 className="t-section">{theme === 'light' ? 'Light' : 'Dark'}</h2>
        {children}
      </div>
    </div>
  );
}

export function KitPage() {
  return (
    <Page>
      <PageHeader title="Component kit" action={<Button variant="primary">Primary action</Button>} />
      <Themed theme="light">
        <Gallery />
      </Themed>
      <Themed theme="dark">
        <Gallery />
      </Themed>
    </Page>
  );
}
