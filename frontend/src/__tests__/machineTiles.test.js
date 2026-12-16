import { describe, expect, it } from 'vitest';
import { machineTiles } from '../attention.js';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { GuestChecking } from '../VmExtras.jsx';
import { hubbleOffNotice, isHubbleDisabled, recentFlowsEmpty } from '../networkNotice.js';

const OK = ['Running'];
const vm = (status, age = '1m') => ({ status, age, name: status });

describe('machine tiles', () => {
  it('count every machine exactly once', () => {
    const rows = [vm('Running'), vm('Running'), vm('Pending'), vm('Error'), vm('Failed'), vm('Halted'), vm('Pending', '2h')];
    const t = machineTiles(rows, OK);
    expect(t).toEqual({ total: 7, healthy: 2, starting: 1, stopped: 1, attention: 3 });
    expect(t.healthy + t.starting + t.stopped + t.attention).toBe(t.total);
  });
  it('sends a running machine FluxVM cannot control to need a look', () => {
    const t = machineTiles([{ ...vm('Running'), control: { reason: 'ControlSocketMissing' } }], OK);
    expect(t).toMatchObject({ healthy: 0, attention: 1 });
  });
});

describe('Hubble-off notice', () => {
  const msg = 'Netra returned 502 Bad Gateway: Hubble integration is disabled; enable it in the Netra settings';
  it('is informational, not an error, only for the Hubble-disabled case', () => {
    expect(isHubbleDisabled(msg)).toBe(true);
    expect(hubbleOffNotice(msg)).toMatch(/standalone eBPF/);
    expect(hubbleOffNotice('connection refused')).toBe('');
  });
});

describe('Paqtra empty flow list', () => {
  it('explains an empty list while Hubble ingest is active', () => {
    const status = { hubble_connected: true, flows_per_second: 3.2 };
    expect(recentFlowsEmpty({ status, onlyDropped: false })).toMatch(/ingesting about 3.2 flows\/s/);
  });
  it('keeps the plain wording when nothing is flowing', () => {
    expect(recentFlowsEmpty({ status: { hubble_connected: true, flows_per_second: 0 }, onlyDropped: false })).toBe('Paqtra returned no flows.');
    expect(recentFlowsEmpty({ status: { flows_per_second: 5 }, onlyDropped: true })).toMatch(/dropped/);
  });
});

describe('Guest tab while checking', () => {
  const html = (slow) => renderToStaticMarkup(createElement(GuestChecking, { slow, onRetry() {} }));
  it('only says Checking at first', () => {
    expect(html(false)).toContain('Checking the guest runtime');
    expect(html(false)).not.toContain('Retry');
  });
  it('explains the wait and offers a retry once it is slow', () => {
    expect(html(true)).toMatch(/not ready yet, retrying/);
    expect(html(true)).toContain('Retry now');
  });
});
