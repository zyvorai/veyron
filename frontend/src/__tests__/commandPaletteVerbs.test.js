// @vitest-environment jsdom
import { createElement, act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../CommandPalette.jsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Element.prototype.scrollIntoView = () => {}; // jsdom has none
let root, host;
const rows = [
  { id: 'default/web-01', name: 'web-01', ns: 'default', status: 'Running', os: 'Ubuntu', host: 'n1' },
  { id: 'default/db-01', name: 'db-01', ns: 'default', status: 'Stopped', os: '—', host: '—' },
];
const data = { vms: { l: 'Machines', I: () => null, rows } };

beforeEach(() => localStorage.clear());
afterEach(() => { act(() => root?.unmount()); host?.remove(); });

async function mount(props = {}) {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  const p = { go: vi.fn(), onVerb: vi.fn(), onClose: vi.fn(), role: 'admin', ...props };
  await act(async () =>
    root.render(createElement(CommandPalette, { open: true, data, theme: 'dark', onToggleTheme() {}, onCreate() {}, onConsole() {}, onAsk: null, ...p })),
  );
  return p;
}
const type = async (text) => {
  const input = host.querySelector('input');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};
const labels = () => [...host.querySelectorAll('.cmdk-item b')].map((b) => b.textContent);
const enter = async () => act(async () => host.querySelector('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));

describe('palette machine verbs', () => {
  it('"restart web-01" puts the restart of that machine first', async () => {
    await mount();
    await type('restart web-01');
    expect(labels()[0]).toBe('Restart web-01');
    expect(labels()).not.toContain('Restart db-01');
  });

  it('understands synonyms: "reboot web" finds Restart web-01', async () => {
    await mount();
    await type('reboot web');
    expect(labels()[0]).toBe('Restart web-01');
  });

  it('Enter hands the verb and the machine to onVerb and closes the palette', async () => {
    const p = await mount();
    await type('snapshot db-01');
    await enter();
    expect(p.onVerb).toHaveBeenCalledTimes(1);
    expect(p.onVerb.mock.calls[0][0]).toBe('snapshot');
    expect(p.onVerb.mock.calls[0][1].id).toBe('default/db-01');
    expect(p.onClose).toHaveBeenCalled();
  });

  it('only offers verbs the machine can take: Start for a stopped one, never Restart', async () => {
    await mount();
    await type('db-01');
    expect(labels()).toContain('Start db-01');
    expect(labels()).not.toContain('Restart db-01');
  });

  it('offers no verbs to a read-only role', async () => {
    await mount({ role: 'readonly' });
    await type('restart web-01');
    expect(labels().some((l) => l.startsWith('Restart'))).toBe(false);
  });

  it('offers none when the host app gives no onVerb', async () => {
    await mount({ onVerb: undefined });
    await type('restart web-01');
    expect(labels().some((l) => l.startsWith('Restart'))).toBe(false);
  });

  it('keeps verbs out of the empty palette and out of recents and pins', async () => {
    await mount();
    expect(labels().some((l) => /^(Start|Stop|Restart|Pause|Snapshot) /.test(l))).toBe(false);
    await type('restart web-01');
    expect(host.querySelector('.cmdk-pin[aria-label="Pin Restart web-01"]')).toBeNull();
    await enter();
    expect(localStorage.getItem('veyron_palette_recent')).toBeNull();
  });
});
