// @vitest-environment jsdom
import { createElement, act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../CommandPalette.jsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Element.prototype.scrollIntoView = () => {}; // jsdom has none
let root, host;
const rows = [
  { id: 'ns/web-01', name: 'web-01', ns: 'ns', status: 'Running', os: 'Ubuntu', host: 'n1' },
  { id: 'ns/db-01', name: 'db-01', ns: 'ns', status: 'Stopped', os: '—', host: '—' },
];
const data = { vms: { l: 'Machines', I: () => null, rows } };

beforeEach(() => localStorage.clear());
afterEach(() => { act(() => root?.unmount()); host?.remove(); });

async function mount(go = vi.fn()) {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  const onClose = vi.fn();
  await act(async () =>
    root.render(createElement(CommandPalette, { open: true, onClose, data, go, theme: 'dark', onToggleTheme() {}, onCreate() {}, onConsole() {}, onAsk: null })),
  );
  return { go, onClose };
}
const groups = () => [...host.querySelectorAll('.cmdk-group')].map((g) => g.textContent);
const type = async (text) => {
  const input = host.querySelector('input');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};
const pinBtn = (label) => host.querySelector(`button[aria-label="${label}"]`);

describe('command palette pins and recents', () => {
  it('pins a machine from the search results and shows it first when the palette is empty', async () => {
    await mount();
    await type('web-01');
    await act(async () => pinBtn('Pin web-01').click());
    expect(JSON.parse(localStorage.getItem('veyron_palette_pins'))).toEqual(['res:vms:ns/web-01']);
    expect(pinBtn('Unpin web-01').getAttribute('aria-pressed')).toBe('true');
    await type('');
    expect(groups()[0]).toBe('Pinned');
    expect(host.querySelector('.cmdk-item b').textContent).toBe('web-01');
  });

  it('unpins with the same button', async () => {
    localStorage.setItem('veyron_palette_pins', JSON.stringify(['res:vms:ns/web-01']));
    await mount();
    await act(async () => pinBtn('Unpin web-01').click());
    expect(JSON.parse(localStorage.getItem('veyron_palette_pins'))).toEqual([]);
    expect(groups()).not.toContain('Pinned');
  });

  it('toggles the highlighted row with ⌘D without opening it', async () => {
    const { go, onClose } = await mount();
    await type('db-01');
    await act(async () => {
      host.querySelector('input').dispatchEvent(new KeyboardEvent('keydown', { key: 'd', metaKey: true, bubbles: true }));
    });
    expect(JSON.parse(localStorage.getItem('veyron_palette_pins'))).toEqual(['res:vms:ns/db-01']);
    expect(go).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('lists a machine you opened under Recent next time, below any pins', async () => {
    const { go } = await mount();
    await type('db-01');
    await act(async () => host.querySelector('.cmdk-item').click());
    expect(go).toHaveBeenCalledWith('vms', 'ns/db-01');
    act(() => root.unmount());
    host.remove();
    localStorage.setItem('veyron_palette_pins', JSON.stringify(['res:vms:ns/web-01']));
    await mount();
    expect(groups().slice(0, 2)).toEqual(['Pinned', 'Recent']);
  });

  it('ignores a pin to a machine that is gone', async () => {
    localStorage.setItem('veyron_palette_pins', JSON.stringify(['res:vms:ns/deleted']));
    await mount();
    expect(groups()).not.toContain('Pinned');
  });

  it('keeps the group heading outside the row so the star centres on its own row', async () => {
    await mount();
    expect(host.querySelectorAll('.cmdk-group').length).toBeGreaterThan(0);
    expect(host.querySelector('.cmdk-row .cmdk-group')).toBeNull();
    for (const row of host.querySelectorAll('.cmdk-row')) expect(row.querySelectorAll('.cmdk-item')).toHaveLength(1);
  });

  it('has no pin button on ask rows', async () => {
    await mount();
    await type('? which vms are stopped');
    expect(host.querySelector('button[aria-label^="Pin Find"]')).toBeNull();
  });
});
