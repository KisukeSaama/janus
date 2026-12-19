import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { Badge, Card, DefinitionList, Disclosure, EmptyState, ErrorState, KpiCard, Note, SkeletonLines } from './Display';

describe('Badge', () => {
  it('says its status in words, on the tone asked for', () => {
    renderWithProviders(
      <>
        <Badge>Paused</Badge>
        <Badge tone="danger">Expired</Badge>
      </>,
    );
    expect(screen.getByText('Paused')).toHaveClass('badge');
    expect(screen.getByText('Paused')).not.toHaveClass('badge-neutral');
    expect(screen.getByText('Expired')).toHaveClass('badge-danger');
  });
});

describe('KpiCard', () => {
  it('shows a label and its figure, and a skeleton while loading', () => {
    const { rerender } = renderWithProviders(<KpiCard label="Calls 24h" value="48,213" accent />);
    expect(screen.getByText('Calls 24h')).toBeInTheDocument();
    expect(screen.getByText('48,213')).toHaveClass('t-kpi', 'kpi-accent');

    rerender(<KpiCard label="Calls 24h" value="48,213" loading />);
    expect(screen.queryByText('48,213')).not.toBeInTheDocument();
  });
});

describe('Card', () => {
  it('is a region named by its title, with a count and a right slot', () => {
    renderWithProviders(
      <Card title="Services" count={1204} actions={<button>New service</button>}>
        body
      </Card>,
    );
    const card = screen.getByRole('region', { name: 'Services' });
    expect(card).toHaveTextContent('1,204');
    expect(screen.getByRole('heading', { name: 'Services', level: 2 })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'New service' })).toBeInTheDocument();
  });

  it('draws no header without a title or an action', () => {
    renderWithProviders(<Card>body</Card>);
    expect(screen.queryByRole('heading')).not.toBeInTheDocument();
  });
});

describe('the four states', () => {
  it('loading announces itself once', () => {
    renderWithProviders(<SkeletonLines />);
    expect(screen.getByRole('status', { name: 'Loading' })).toHaveAttribute('aria-busy', 'true');
  });

  it('empty is a sentence and its action', () => {
    renderWithProviders(<EmptyState action={<button>Connect a service</button>}>Connect a first service to see it here.</EmptyState>);
    expect(screen.getByText('Connect a first service to see it here.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Connect a service' })).toBeInTheDocument();
  });

  it('error is plain language with a retry', async () => {
    const onRetry = vi.fn();
    renderWithProviders(<ErrorState onRetry={onRetry} />);
    expect(screen.getByRole('alert')).toHaveTextContent('This could not be loaded.');
    expect(screen.getByRole('alert').textContent).not.toMatch(/\d{3}/);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledOnce();
  });

  it('error waits while a retry is on its way', () => {
    renderWithProviders(<ErrorState message="Janus is not answering." onRetry={() => undefined} retrying />);
    expect(screen.getByRole('button', { name: 'Retry' })).toBeDisabled();
  });
});

describe('Note', () => {
  it('is an alert when it reports a failure, and whatever role it is given otherwise', () => {
    renderWithProviders(
      <>
        <Note tone="danger">Refused.</Note>
        <Note tone="warning" role="note">
          Remote site.
        </Note>
        <Note>Plain.</Note>
      </>,
    );
    expect(screen.getByRole('alert')).toHaveTextContent('Refused.');
    expect(screen.getByRole('note')).toHaveTextContent('Remote site.');
  });
});

describe('DefinitionList', () => {
  it('draws a dash for a fact with no value', () => {
    renderWithProviders(
      <DefinitionList
        items={[
          { term: 'Key age', value: '42 days' },
          { term: 'Origins', value: null },
        ]}
      />,
    );
    expect(screen.getByText('42 days')).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'None' })).toHaveTextContent('—');
  });
});

describe('Disclosure', () => {
  it('keeps its content behind a click', async () => {
    renderWithProviders(<Disclosure summary="Limits">inside</Disclosure>);
    const details = screen.getByText('Limits').closest('details');
    expect(details).not.toHaveAttribute('open');
    await userEvent.setup().click(screen.getByText('Limits'));
    expect(details).toHaveAttribute('open');
  });
});
