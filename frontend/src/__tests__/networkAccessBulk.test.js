// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import { NetworkAccessPage } from '../NetworkAccess.jsx';
import { NA_FILTER_KEY } from '../vmTabs.js';
import { bulkSelection, planFingerprint, planSignature } from '../networkAccess.js';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const vm = (name, namespace = 'default', mode = 'inherit') => ({ name, namespace, mode, running: true, blocked: 0, agent_connected: true });

let fleet;
let apply;
let root;
let host;

// The server's side of /egress/apply: only machines that exist and are named come back.
const answer = async ({ selector, dry_run: dry }) => ({
  results: fleet
    .filter((m) => selector.namespaces.includes(m.namespace) && selector.names.includes(m.name))
    .map((m) => ({ namespace: m.namespace, name: m.name, from: m.mode, to: 'allowlist', rules: 2, unchanged: false, ...(dry ? {} : { ok: true }) })),
});

const flush = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });
const $ = (sel) => host.querySelector(sel);
const button = (text) => [...host.querySelectorAll('button')].find((b) => b.textContent.trim().startsWith(text));
const click = async (el) => { await act(async () => { el.click(); }); await flush(); };
const box = (key) => $(`input[aria-label="Select ${key}"]`);
const change = () => button('Change ');
const sheet = () => $('.na-sheet');
const type = async (value) => {
  const input = $('input[aria-label="Filter VMs"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};
const refresh = () => click(button('Refresh'));
const writes = () => apply.mock.calls.map((c) => c[0]).filter((b) => b.dry_run === false);

async function mount() {
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  await act(async () => { root.render(createElement(NetworkAccessPage)); });
  await flush();
}

beforeEach(() => {
  window.matchMedia = () => ({ matches: true, addEventListener() {}, removeEventListener() {} });
  sessionStorage.clear();
  fleet = [vm('web-1'), vm('web-2'), vm('db-1'), vm('db-1', 'prod')];
  vi.spyOn(api, 'egressOverview').mockImplementation(async () => ({ items: fleet.map((m) => ({ ...m })) }));
  vi.spyOn(api, 'egressPresets').mockResolvedValue({ presets: [{ id: 'platform-packages', title: 'Packages', risk: 'low' }, { id: 'isolated', title: 'Isolated', risk: 'none' }] });
  apply = vi.spyOn(api, 'egressApply').mockImplementation(answer);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  vi.restoreAllMocks();
});

describe('bulk network change needs an explicit selection', () => {
  it('is disabled with nothing selected and says why', async () => {
    await mount();
    expect(change().disabled).toBe(true);
    expect(change().getAttribute('aria-label')).toContain('Select at least one VM');
    expect(document.getElementById(change().getAttribute('aria-describedby')).textContent).toContain('Select at least one VM');
    await click(change());
    expect(sheet()).toBeNull();
  });

  it('a deep link filter selects nothing', async () => {
    sessionStorage.setItem(NA_FILTER_KEY, 'web-1');
    await mount();
    expect(box('default/web-1').checked).toBe(false);
    expect(change().disabled).toBe(true);
  });

  it('selects all shown only, and clears', async () => {
    await mount();
    await type('web');
    await click(button('Select all shown (2)'));
    expect(change().textContent).toContain('Change 2 selected');
    await type('');
    expect(box('default/db-1').checked).toBe(false);
    await click(button('Clear selection'));
    expect(change().disabled).toBe(true);
  });

  it('previews and applies exactly the selected VMs', async () => {
    await mount();
    await click(box('default/web-2'));
    await click(box('prod/db-1'));
    await click(change());
    expect(button('Apply').disabled).toBe(true);
    await click(button('Preview'));
    await click(button('Apply to 2'));
    expect(writes().map((b) => b.selector)).toEqual([
      { namespaces: ['default'], names: ['web-2'] },
      { namespaces: ['prod'], names: ['db-1'] },
    ]);
    expect(sheet().textContent).toContain('Done: 2 changes');
  });

  it('keeps a hidden selection but blocks the change until it is resolved', async () => {
    await mount();
    await click(box('default/web-1'));
    await click(box('default/db-1'));
    await type('web');
    expect(change().disabled).toBe(true);
    expect(host.textContent).toContain('1 of 2 selected is hidden by the filter');
    await click(button('Show all VMs'));
    expect(box('default/db-1').checked).toBe(true);
    expect(change().textContent).toContain('Change 2 selected');
    await type('web');
    await click(button('Unselect hidden'));
    expect(change().textContent).toContain('Change 1 selected');
    await type('');
    expect(box('default/db-1').checked).toBe(false);
  });

  it('drops deleted VMs from the selection and says so', async () => {
    await mount();
    await click(box('default/web-1'));
    await click(box('default/web-2'));
    fleet = fleet.filter((m) => m.name !== 'web-2');
    await refresh();
    expect(host.textContent).toContain('no longer exists: default/web-2');
    expect(change().textContent).toContain('Change 1 selected');
    fleet.push(vm('web-2'));
    await refresh();
    expect(box('default/web-2').checked).toBe(false);
  });
});

describe('a preview only covers what it showed', () => {
  const previewTwo = async () => {
    await mount();
    await click(box('default/web-1'));
    await click(box('default/web-2'));
    await click(change());
    await click(button('Preview'));
    expect(button('Apply to 2').disabled).toBe(false);
  };

  it('needs a new preview when the live list changes', async () => {
    await previewTwo();
    fleet = fleet.map((m) => (m.name === 'web-1' ? { ...m, mode: 'open' } : m));
    await refresh();
    expect(sheet().textContent).toContain('changed since the preview');
    expect(button('Apply').disabled).toBe(true);
  });

  it('needs a new preview when the preset changes', async () => {
    await previewTwo();
    const select = sheet().querySelector('select');
    await act(async () => {
      select.value = 'isolated';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(button('Apply').disabled).toBe(true);
  });

  it('writes nothing when the server answers differently at apply time', async () => {
    await previewTwo();
    fleet = fleet.filter((m) => m.name !== 'web-2'); // deleted without the page reloading
    await click(button('Apply to 2'));
    expect(writes()).toEqual([]);
    expect(sheet().textContent).toContain('Nothing was applied');
    expect(sheet().querySelector('h3').textContent).toBe('Change 1 VM');
    expect(button('Apply').disabled).toBe(true);
  });

  it('writes nothing when the panel is closed while checking', async () => {
    await previewTwo();
    let release;
    apply.mockImplementationOnce((body) => new Promise((r) => { release = () => r(answer(body)); }));
    await click(button('Apply to 2'));
    await click($('.na-sheet button[aria-label="Close"]'));
    await act(async () => { release(); });
    await flush();
    expect(writes()).toEqual([]);
  });

  it('rejects a preview that is missing a selected VM', async () => {
    await mount();
    await click(box('default/web-1'));
    await click(box('default/web-2'));
    await click(change());
    fleet = fleet.filter((m) => m.name !== 'web-2');
    await click(button('Preview'));
    expect(sheet().textContent).toContain('Not found any more: default/web-2');
    expect(button('Apply').disabled).toBe(true);
  });
});

describe('selection helpers', () => {
  it('never reads an empty selection as everything', () => {
    const items = [vm('a'), vm('b')];
    expect(bulkSelection(items, items, new Set()).targets).toEqual([]);
  });

  it('compares previews regardless of order', () => {
    expect(planSignature([vm('a'), vm('b')], 'p', '')).toBe(planSignature([vm('b'), vm('a')], 'p', ''));
    expect(planSignature([vm('a')], 'p', '')).not.toBe(planSignature([vm('a')], 'p', '1h'));
    const r = [{ namespace: 'd', name: 'a' }, { namespace: 'd', name: 'b' }];
    expect(planFingerprint(r)).toBe(planFingerprint([...r].reverse()));
  });
});
