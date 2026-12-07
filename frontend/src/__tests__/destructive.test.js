import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy, deletePlan, deletePrompt } from '../destructive.js';
import { RES_META } from '../resources.js';

const SRC = fileURLToPath(new URL('..', import.meta.url));
const sources = readdirSync(SRC)
  .filter((f) => /\.jsx?$/.test(f))
  .map((f) => [f, readFileSync(`${SRC}/${f}`, 'utf8')]);
const apiSource = sources.find(([f]) => f === 'api.js')[1];
const guarded = apiSource.slice(apiSource.indexOf('export const destructiveApi = {'));

const spyAll = () => Object.keys(destructiveApi).map((k) => vi.spyOn(destructiveApi, k).mockResolvedValue({}));
const calls = (spies) => spies.reduce((n, s) => n + s.mock.calls.length, 0);

describe('no destructive call is reachable without a confirmation', () => {
  it('keeps every destructive method off `api`', () => {
    for (const k of Object.keys(destructiveApi)) {
      // reclaimOrphans: `api` only has the dry run, under another name.
      expect(api[k], k).toBeUndefined();
    }
    const risky = Object.keys(api).filter((k) => /delete|destroy|remove|reboot|drain|purge|evict|hotremove/i.test(k));
    expect(risky).toEqual([]);
  });

  it('only destructive.js can see destructiveApi', () => {
    const users = sources.filter(([f, s]) => f !== 'api.js' && /\bdestructiveApi\b/.test(s)).map(([f]) => f);
    expect(users).toEqual(['destructive.js']);
    // Nothing re-exports it or imports the whole module, which would be a way around.
    expect(sources.filter(([, s]) => /import \* as \w+ from '\.\/api\.js'/.test(s))).toEqual([]);
    expect(sources.filter(([, s]) => /export \{[^}]*destructiveApi/.test(s))).toEqual([]);
  });

  it('no DELETE request is written outside destructiveApi', () => {
    const elsewhere = sources.filter(([f, s]) => f !== 'api.js' && /method:\s*['"]DELETE['"]/.test(s)).map(([f]) => f);
    expect(elsewhere).toEqual([]);
    const open = apiSource.slice(0, apiSource.indexOf('export const destructiveApi = {'));
    const owners = open
      .split('\n')
      .reduce(([cur, found], line) => {
        const key = /^ {2}(\w+):/.exec(line)?.[1] || cur;
        return [key, /method:\s*'DELETE'/.test(line) ? [...found, key] : found];
      }, ['', []])[1];
    // A dry run (nothing is deleted without confirm=true) and discarding an unexecuted copilot plan.
    expect(owners.sort()).toEqual(['cancelPlan', 'previewOrphanReclaim']);
    expect(guarded).toMatch(/method: 'DELETE'/);
  });

  it('the generic power and schedule calls cannot be used to delete', () => {
    expect(() => api.vmAction('a', 'b', 'delete')).toThrow(/confirmDestroy/);
    expect(() => api.bulkVmAction('a', ['b'], 'delete')).toThrow(/confirmDestroy/);
    expect(() => api.snapshotScheduleAction('a', 'b', { method: 'DELETE' })).toThrow(/confirmDestroy/);
  });
});

describe('confirmDestroy', () => {
  it('calls nothing when the user cancels, and asks with a danger dialog', async () => {
    const ask = vi.fn().mockResolvedValue(false);
    const fn = vi.fn();
    expect(await confirmDestroy({ title: 't', message: 'm' }, fn, { ask })).toBe(false);
    expect(fn).not.toHaveBeenCalled();
    expect(ask).toHaveBeenCalledWith(expect.objectContaining({ danger: true, title: 't' }));
  });

  it('refuses to run without saying what it will do', async () => {
    await expect(confirmDestroy({ title: 't' }, vi.fn(), { ask: async () => true })).rejects.toThrow();
  });
});

const target = (page) => ({
  name: 'x', ns: 'default', id: 'default/x', catalog: true, vm: 'v', ...(page === 'pvcs' ? { size: '10Gi' } : {}),
});

describe('delete on every resource page', () => {
  const pages = Object.entries(RES_META).filter(([, m]) => m.acts?.includes('delete')).map(([p]) => p);

  it('covers the pages that were deleting with no dialog', () => {
    expect(pages).toEqual(expect.arrayContaining(['pvcs', 'images', 'vms', 'backups', 'pods', 'networks', 'templates', 'migrations']));
  });

  it.each(pages)('%s: cancel does nothing, confirm calls the API', async (page) => {
    const spies = spyAll();
    const plan = deletePlan(page, [target(page)]);
    expect(plan.title).toContain('x');
    await confirmDestroy(plan, plan.run, { ask: async () => false });
    expect(calls(spies)).toBe(0);
    await confirmDestroy(plan, plan.run, { ask: async () => true });
    expect(calls(spies)).toBe(1);
    spies.forEach((s) => s.mockRestore());
  });

  it.each(pages)('%s: a bulk delete names the count', (page) => {
    const plan = deletePlan(page, [target(page), { ...target(page), name: 'y' }, { ...target(page), name: 'z' }]);
    expect(plan.title).toMatch(/ 3 /);
    expect(plan.message).toMatch(/ 3 [\s\S]*x\ny\nz/);
    expect(plan.confirmLabel).toMatch(/3/);
  });

  it('lists at most ten names but still counts them all', () => {
    const many = Array.from({ length: 14 }, (_, i) => ({ name: `d${i}` }));
    const p = deletePrompt('disk', many);
    expect(p.title).toBe('Delete 14 disks?');
    expect(p.message).toContain('and 4 more');
  });

  it('reports machines a bulk delete could not remove', async () => {
    const spy = vi.spyOn(destructiveApi, 'bulkDeleteVms').mockResolvedValue({ results: [{ name: 'y', ok: false, error: 'boom' }] });
    const plan = deletePlan('vms', [target('vms'), { ...target('vms'), name: 'y' }]);
    await expect(confirmDestroy(plan, plan.run, { ask: async () => true })).rejects.toThrow('y: boom');
    spy.mockRestore();
  });

  it('refuses builtin templates and non-catalog images before asking', () => {
    expect(deletePlan('templates', [{ name: 'a' }]).error).toBeTruthy();
    expect(deletePlan('images', [{ name: 'a' }]).error).toBeTruthy();
  });
});
