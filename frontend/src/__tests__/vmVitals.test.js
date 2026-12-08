// @vitest-environment jsdom
// The CPU and memory cards read the same on the summary panel and on the VM's own page.
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import { Inspector } from '../Inspector.jsx';
import { VmPage } from '../VmPage.jsx';
import { RES_META } from '../resources.js';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const row = { id: 'default/web', name: 'web', ns: 'default', status: 'Running', cpu: 2, ram: 4, cdroms: [] };
const res = { ...RES_META.vms, rows: [row] };
const surfaces = {
  'summary panel': [Inspector, { res, row, onAct() {} }],
  'full page': [VmPage, { route: { ns: 'default', name: 'web', tab: 'Info' }, res, row, role: 'admin', loaded: true, onAct() {}, onTab() {} }],
};

let root;
let host;

async function mount([component, props]) {
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  await act(async () => { root.render(createElement(component, props)); });
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
  return host.querySelector('.spark');
}

beforeEach(() => {
  vi.spyOn(api, 'vmEvents').mockResolvedValue([]);
  vi.spyOn(api, 'vmSecurity').mockResolvedValue({});
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  vi.restoreAllMocks();
});

describe.each(Object.entries(surfaces))('VM vitals on the %s', (_, surface) => {
  it('labels CPU as an average and shows the readings', async () => {
    vi.spyOn(api, 'vmMetrics').mockResolvedValue({ cpu_usage_percent: 137.4, host_memory_bytes: 1.5 * 1024 ** 3 });
    const cards = await mount(surface);
    const label = cards.querySelector('[title="Percent of one core, averaged since the VM started"]');
    expect(label.textContent).toBe('CPU avg');
    expect(cards.textContent).toContain('CPU avg 137%');
    expect(cards.textContent).toContain('1.5 GiB held on host');
    expect(cards.textContent).toContain('Guest usage not reported');
    expect(cards.querySelector('polyline')).not.toBeNull();
  });

  it('says a missing reading is unavailable instead of drawing zero', async () => {
    vi.spyOn(api, 'vmMetrics').mockResolvedValue({ cpu_usage_percent: null, host_memory_bytes: null });
    const cards = await mount(surface);
    expect(cards.textContent).toContain('CPU avg —');
    expect(cards.textContent).toContain('No live metrics');
    expect(cards.textContent).toContain('No host reading');
    expect(cards.textContent).not.toContain('%');
    expect(cards.querySelector('polyline')).toBeNull();
  });
});
