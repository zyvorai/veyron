import { createElement } from 'react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { veleroView } from '../chapters.jsx';
import { Inspector, VmTab, guestResult } from '../Inspector.jsx';
import { api } from '../api.js';
import { RES_META } from '../resources.js';

const src = (f) => readFileSync(fileURLToPath(new URL(`../${f}`, import.meta.url)), 'utf8');

describe('Velero status', () => {
  it('is ready only when a backup could actually be stored', () => {
    expect(veleroView({ velero_available: true, backups_functional: true, backups: [{ name: 'b' }] })).toMatchObject({ usable: true, backups: ['b'] });
    expect(veleroView({ velero_available: false }).headline).toMatch(/not installed/);
    expect(veleroView({ velero_available: true, backups_functional: false }).usable).toBe(false);
    expect(veleroView({ error: 'nope' }).usable).toBe(false);
  });
  it('the console never claims a dry run', () => {
    const dr = src('chapters.jsx');
    expect(dr.slice(dr.indexOf('export function DrPage'), dr.indexOf('export function veleroView'))).not.toMatch(/dry.?run/i);
  });
});

describe('a failed guest command is an error', () => {
  it('throws on success: false, in either envelope', () => {
    expect(() => guestResult({ success: false, message: 'PowerShell exited with 1' })).toThrow(/exited with 1/);
    expect(() => guestResult({ data: { success: false } })).toThrow(/failed inside the guest/);
    expect(guestResult({ success: true }).success).toBe(true);
  });
});

describe('unread is not empty', () => {
  const live = { events: [], eventsError: 'forbidden', loading: false };
  it('says the events could not be read', () => {
    const html = renderToStaticMarkup(createElement(VmTab, { tab: 'Events', res: RES_META.vms, row: { name: 'a' }, live }));
    expect(html).toContain('Could not read events: forbidden');
    expect(html).not.toContain('No recent events');
  });
  it('offers no Events tab where nothing is fetched', () => {
    const html = renderToStaticMarkup(createElement(Inspector, { res: RES_META.pvcs, row: { id: 'a', name: 'a' } }));
    expect(html).not.toContain('role="tab');
  });
});

describe('controls that did nothing are gone', () => {
  it('has no internet-egress or run-strategy control', () => {
    expect(api.putInternet).toBeUndefined();
    expect(src('Inspector.jsx')).not.toMatch(/Internet egress|Run strategy/);
  });
});
