import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { createDialogManager } from '../dialogCore.js';
import { confirmDestroy, deletePlan, offerStop } from '../destructive.js';
import { NewSheet } from '../pages.jsx';

describe('confirm with a third choice', () => {
  it('resolves "alt" when chosen, and ignores it when no altLabel was given', async () => {
    const m = createDialogManager();
    const a = m.askConfirm({ title: 'Delete?', altLabel: 'Stop it instead' });
    expect(m.current().spec.altLabel).toBe('Stop it instead');
    m.choose(m.current().id, 'alt');
    expect(await a).toBe('alt');
    const b = m.askConfirm({ title: 'Delete?' });
    expect(m.choose(m.current().id, 'alt')).toBe(false);
    m.submit(m.current().id, {});
    expect(await b).toBe(true);
  });
});

describe('offerStop', () => {
  const plan = () => deletePlan('vms', [{ name: 'web', ns: 'default' }]);
  it('stop-instead deletes nothing and flags the stop', async () => {
    const ask = vi.fn().mockResolvedValue('alt');
    const state = { chosen: false };
    const run = vi.fn();
    expect(await confirmDestroy(plan(), run, { ask: offerStop(ask, state) })).toBe(false);
    expect(run).not.toHaveBeenCalled();
    expect(state.chosen).toBe(true);
    expect(ask.mock.calls[0][0].altLabel).toBe('Stop it instead');
  });
  it('delete still deletes, cancel does nothing', async () => {
    const state = { chosen: false };
    const run = vi.fn();
    expect(await confirmDestroy(plan(), run, { ask: offerStop(async () => true, state) })).toBe(true);
    expect(run).toHaveBeenCalledTimes(1);
    expect(await confirmDestroy(plan(), run, { ask: offerStop(async () => false, state) })).toBe(false);
    expect(run).toHaveBeenCalledTimes(1);
    expect(state.chosen).toBe(false);
  });
});

describe('create sheet without a key', () => {
  it('offers to generate a key pair next to the no-key warning', () => {
    const html = renderToStaticMarkup(createElement(NewSheet, {
      res: { kind: 'VirtualMachine', rows: [] }, templates: [{ name: 'ubuntu-24.04' }], storageClasses: [], onClose() {}, onCreate() {}, user: { role: 'admin' },
    }));
    expect(html).toContain('No SSH key: I understand');
    expect(html).toContain('Generate a key pair instead');
  });
});
