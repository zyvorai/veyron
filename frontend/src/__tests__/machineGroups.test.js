import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy } from '../destructive.js';
import {
  ACTIONS, DESTRUCTIVE, compareFields, compareTable, groupBody, groupFields, mapGroup, nameError,
  parseSelector, plannedCount, reportLines, runSummary, selectorText,
} from '../machineGroups.js';
import { RES_META, NAV } from '../resources.js';

const report = {
  group: 'web', action: 'stop', dryRun: true, total: 3, succeeded: 0, failed: 0, skipped: 1,
  results: [
    { name: 'web-1', namespace: 'prod', outcome: 'planned', message: 'Would stop (now Running)' },
    { name: 'web-2', namespace: 'prod', outcome: 'skipped', message: 'Already stopped' },
    { name: 'web-3', namespace: 'prod', outcome: 'planned', message: 'Would stop (now Running)' },
  ],
};

describe('machine group forms', () => {
  it('parses and prints label selectors', () => {
    expect(parseSelector('tier=web, env=prod')).toEqual({ tier: 'web', env: 'prod' });
    expect(parseSelector('')).toEqual({});
    expect(selectorText({ tier: 'web', env: 'prod' })).toBe('tier=web, env=prod');
  });

  it('builds the request body and validates the fields', () => {
    const body = groupBody({ name: ' web ', namespace: 'prod', selector: 'tier=web', names: 'a, b', concurrency: '8', description: '' });
    expect(body).toEqual({ name: 'web', namespace: 'prod', selector: { tier: 'web' }, names: ['a', 'b'], description: '', concurrency: 8 });
    const f = Object.fromEntries(groupFields().map((x) => [x.name, x]));
    expect(nameError('web-1')).toBeNull();
    expect(nameError('Web')).toBeTruthy();
    expect(f.namespace.validate('all')).toBeTruthy();
    expect(f.namespace.validate('prod')).toBeNull();
    expect(f.concurrency.validate('17')).toBeTruthy();
    expect(f.concurrency.validate('4')).toBeNull();
    expect(f.selector.validate('a b')).toBeTruthy();
    expect(f.selector.required).toBe(false);
  });

  it('maps a group to a table row', () => {
    const r = mapGroup({ name: 'web', namespace: 'prod', selector: { tier: 'web' }, names: [], concurrency: 4 });
    expect(r).toMatchObject({ id: 'web', ns: 'prod', selector: 'tier=web', machines: '—', concurrency: 4 });
  });

  it('is on the Compute page of the console', () => {
    expect(RES_META.mgroups.kind).toBe('MachineGroup');
    expect(NAV.find((g) => g.g === 'Compute').items.some((i) => i[0] === 'mgroups')).toBe(true);
  });
});

describe('plans and results', () => {
  it('counts what would run and lists each machine', () => {
    expect(plannedCount(report)).toBe(2);
    expect(reportLines(report)[1]).toBe('web-2: skipped (Already stopped)');
    const many = { results: Array.from({ length: 20 }, (_, i) => ({ name: `m${i}`, outcome: 'planned', message: '' })) };
    expect(reportLines(many, 5)).toHaveLength(6);
    expect(reportLines(many, 5)[5]).toBe('…and 15 more');
  });

  it('summarises a real run', () => {
    expect(runSummary({ action: 'restart', total: 5, succeeded: 3, failed: 1, skipped: 1 })).toBe('restart: 3 of 5 done, 1 failed, 1 skipped');
  });

  it('treats stop, restart and delete as the ones that need the name typed', () => {
    expect([...DESTRUCTIVE].sort()).toEqual(['delete', 'restart', 'stop']);
    expect(ACTIONS.map((a) => a.value)).toEqual(['start', 'snapshot', 'stop', 'restart', 'delete']);
  });
});

describe('compare table', () => {
  const cmp = {
    machines: [{ namespace: 'prod', name: 'a' }, { namespace: 'prod', name: 'b' }],
    differences: 1,
    sections: [{ title: 'Spec', rows: [
      { field: 'CPU', values: ['2', '4'], same: false },
      { field: 'Memory', values: ['4Gi', '4Gi'], same: true },
    ] }],
  };
  it('keeps every row, or only the ones that differ', () => {
    expect(compareTable(cmp).heads).toEqual(['', 'a', 'b']);
    expect(compareTable(cmp).rows).toHaveLength(2);
    expect(compareTable(cmp, true).rows.map((r) => r.field)).toEqual(['CPU']);
    expect(compareTable(null).rows).toEqual([]);
  });

  it('asks for two to four names', () => {
    const names = compareFields('prod').find((f) => f.name === 'names');
    expect(names.validate('a')).toBeTruthy();
    expect(names.validate('a, b')).toBeNull();
    expect(names.validate('a,b,c,d,e')).toBeTruthy();
  });
});

describe('the destructive calls are behind confirmDestroy', () => {
  it('refuses stop, restart and delete on the open api', () => {
    for (const a of ['stop', 'restart', 'delete']) expect(() => api.runMachineGroup('web', a)).toThrow(/confirmDestroy/);
  });

  it('applies a stop only after the typed confirmation, and sends the group name as confirm', async () => {
    const spy = vi.spyOn(destructiveApi, 'applyMachineGroup').mockResolvedValue({});
    const no = await confirmDestroy({ title: 't', message: 'm' }, (d) => d.applyMachineGroup('web', 'stop', 'web'), { ask: async () => false });
    expect(no).toBe(false);
    expect(spy).not.toHaveBeenCalled();
    await confirmDestroy({ title: 't', message: 'm' }, (d) => d.applyMachineGroup('web', 'stop', 'web'), { ask: async () => true });
    expect(spy).toHaveBeenCalledWith('web', 'stop', 'web');
    spy.mockRestore();
  });

  it('sends dryRun true for a preview and the confirm text for an apply', async () => {
    const seen = [];
    const orig = globalThis.fetch;
    globalThis.fetch = vi.fn(async (url, opts) => {
      seen.push([url, JSON.parse(opts.body)]);
      return { ok: true, status: 200, text: async () => '{}' };
    });
    try {
      await api.previewMachineGroup('web', 'stop');
      await destructiveApi.applyMachineGroup('web', 'stop', 'web');
      await api.runMachineGroup('web', 'start');
    } finally {
      globalThis.fetch = orig;
    }
    expect(seen).toEqual([
      ['/api/v1/machine-groups/web/actions/stop', { dryRun: true }],
      ['/api/v1/machine-groups/web/actions/stop', { dryRun: false, confirm: 'web' }],
      ['/api/v1/machine-groups/web/actions/start', { dryRun: false }],
    ]);
  });
});
