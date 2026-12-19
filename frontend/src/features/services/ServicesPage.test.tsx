import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';

import { ADMIN, answer, at, renderWithProviders } from '../../test/render';

import { BILLING, ORDERS, backend } from '../../test/fixtures';
import { ServicesPage } from './ServicesPage';

afterEach(() => at('/'));

const row = (name: string) => screen.getByText(name).closest('tr') as HTMLElement;

describe('Services list', () => {
  it('shows a skeleton, then each service with its state, its APIs, its last call and the age of its key', async () => {
    backend();
    at('/services');
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    expect(screen.getByRole('table', { name: 'Services' })).toHaveAttribute('aria-busy', 'true');

    const orders = within(await waitFor(() => row('orders-api')));
    expect(orders.getByText('Active')).toBeInTheDocument();
    expect(orders.getByRole('cell', { name: '1' })).toBeInTheDocument();
    expect(orders.getByText('12 days ago')).toBeInTheDocument();

    // The server says it never called: the service has never been seen, and its key is past the rotation age.
    const billing = within(row('billing-worker'));
    expect(billing.getByText('Never seen')).toBeInTheDocument();
    expect(billing.getByText('Never')).toBeInTheDocument();
    expect(billing.getByText('Rotation due')).toBeInTheDocument();

    // Registered by an assistant and holding no key yet: an age would describe a key nobody has.
    const reports = within(row('reports-bot'));
    expect(reports.getByText('added by an assistant')).toBeInTheDocument();
    expect(reports.getByText('Not collected yet')).toBeInTheDocument();
  });

  it('has one primary action', async () => {
    backend();
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    await screen.findByText('orders-api');
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
  });

  it('narrows by name, and says so when nothing matches', async () => {
    backend();
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    await screen.findByText('orders-api');
    await userEvent.type(screen.getByRole('searchbox', { name: 'Search services' }), 'billing');
    expect(screen.queryByText('orders-api')).not.toBeInTheDocument();
    expect(screen.getByText('billing-worker')).toBeInTheDocument();
    await userEvent.type(screen.getByRole('searchbox'), 'zzz');
    expect(screen.getByText('Nothing matches this search.')).toBeInTheDocument();
  });

  it('opens a service from its row', async () => {
    backend();
    at('/services');
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    await userEvent.click(await screen.findByText('orders-api'));
    expect(window.location.pathname).toBe(`/services/${ORDERS.id}`);
  });

  it('says what to do when there is no service, with the one action that does it', async () => {
    backend({ services: [] });
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    expect(await screen.findByText(/No service yet/)).toBeInTheDocument();
    expect(screen.getAllByRole('button', { name: 'New service' })).toHaveLength(1);
    expect(screen.queryByRole('searchbox')).not.toBeInTheDocument();
  });

  it('says plainly that the list could not be loaded, and retries', async () => {
    const server = backend({ failing: ['/applications'] });
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    server.data.failing = [];
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('orders-api')).toBeInTheDocument();
  });

  it('creates a service, shows its key once, then opens the service', async () => {
    const created = { ...BILLING, id: 's-new', name: 'mailer' };
    const server = backend({}, { 'POST /applications': () => answer(200, { application: created, apiKey: 'jns_live_once' }) });
    at('/services');
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    await screen.findByText('orders-api');

    await userEvent.click(screen.getByRole('button', { name: 'New service' }));
    const dialog = within(screen.getByRole('dialog', { name: 'New service' }));
    await userEvent.type(dialog.getByLabelText('Name'), 'mailer');
    await userEvent.type(dialog.getByLabelText(/Allowed origins/), 'https://a.example.com\nhttps://b.example.com');
    await userEvent.click(dialog.getByRole('button', { name: 'Create service' }));

    const shown = within(await screen.findByRole('dialog', { name: 'Key for mailer' }));
    expect(server.sent).toEqual([
      {
        method: 'POST',
        path: '/applications',
        body: { name: 'mailer', description: null, enabled: true, allowedOrigins: ['https://a.example.com', 'https://b.example.com'] },
      },
    ]);
    expect(shown.getByText('jns_live_once')).toBeInTheDocument();
    expect(shown.getByText('s-new')).toBeInTheDocument();
    expect(screen.getByText('Service created')).toBeInTheDocument();

    await userEvent.click(shown.getByRole('button', { name: 'Done' }));
    expect(screen.queryByText('jns_live_once')).not.toBeInTheDocument();
    expect(window.location.pathname).toBe('/services/s-new');
  });

  it('keeps the form open and says why when the service is refused', async () => {
    backend({}, { 'POST /applications': () => answer(409, { detail: 'A service with this name already exists' }) });
    renderWithProviders(<ServicesPage identity={ADMIN} />);
    await screen.findByText('orders-api');
    await userEvent.click(screen.getByRole('button', { name: 'New service' }));
    await userEvent.type(screen.getByLabelText('Name'), 'orders-api');
    await userEvent.click(screen.getByRole('button', { name: 'Create service' }));
    expect(await screen.findByText('A service with this name already exists')).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'New service' })).toBeInTheDocument();
  });
});
