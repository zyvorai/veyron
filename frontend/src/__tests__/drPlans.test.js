import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy } from '../destructive.js';
import {
  checkLabel, checksText, humanMinutes, humanSeconds, mapPlan, nameError, parseChecks, parseSelector, parseTiers, planBody, planDefaults,
  planFields, readinessHeadline, runRows, statusInfo, testLines, testableCount, tiersError, tiersFrom, tiersText,
} from '../drPlans.js';
import { RES_META, NAV } from '../resources.js';

describe('DR check labels', () => {
  it('names every check the readiness reports, including the schedule interval one', () => {
    for (const id of ['exists', 'backup', 'offnode', 'schedule', 'schedule_rpo', 'restore_test', 'rto', 'members', 'tiers']) {
      expect(checkLabel(id)).not.toBe(id);
    }
    expect(checkLabel('schedule_rpo')).toMatch(/RPO/);
    expect(checkLabel('something_new')).toBe('something_new');
  });
});

describe('DR plan forms', () => {
  it('parses tiers and checks', () => {
    expect(parseTiers('db=db-1, db-2; web=web-1')).toEqual([
      { name: 'db', machines: ['db-1', 'db-2'] },
      { name: 'web', machines: ['web-1'] },
    ]);
    expect(parseTiers('')).toEqual([]);
    expect(() => parseTiers('nodash')).toThrow(/NAME=machine/);
    expect(parseChecks('db=Run the query; web=Open it')).toEqual([['db', 'Run the query'], ['web', 'Open it']]);
    expect(tiersError('a=')).toBeTruthy();
    expect(tiersError('a=x')).toBeNull();
  });

  it('builds the body, keeping the wait and timeout of tiers that exist', () => {
    const prev = [{ name: 'db', machines: ['db-1'], waitReady: false, timeoutSeconds: 900, postChecks: [] }];
    const t = tiersFrom('db=db-1; web=web-1', 'web=Open it', prev);
    expect(t[0]).toMatchObject({ name: 'db', waitReady: false, timeoutSeconds: 900, postChecks: [] });
    expect(t[1]).toMatchObject({ name: 'web', waitReady: true, timeoutSeconds: 600, postChecks: ['Open it'] });
    expect(() => tiersFrom('a=x', 'zzz=hi')).toThrow(/no tier of that name/);
    const body = planBody({
      name: ' web ', namespace: 'prod', selector: 'tier=web', names: 'a, b', rpoMinutes: '60', rtoMinutes: '30',
      restoreTestDays: '14', backupSchedule: '', tiers: 'db=a', checks: '', description: '',
    });
    expect(body).toMatchObject({
      name: 'web', namespace: 'prod', selector: { tier: 'web' }, names: ['a', 'b'], rpoMinutes: 60, rtoMinutes: 30,
      restoreTestDays: 14, backupSchedule: null,
    });
    expect(body.tiers).toHaveLength(1);
  });

  it('round-trips a plan through the edit form', () => {
    const p = {
      name: 'web', namespace: 'prod', selector: { tier: 'web' }, names: ['a'], rpoMinutes: 60, rtoMinutes: 30, restoreTestDays: 30,
      tiers: [{ name: 'db', machines: ['a'], waitReady: true, timeoutSeconds: 600, postChecks: ['Check it'] }],
    };
    const d = planDefaults(p);
    expect(d.tiers).toBe('db=a');
    expect(d.checks).toBe('db=Check it');
    expect(tiersText(p.tiers)).toBe('db=a');
    expect(checksText(p.tiers)).toBe('db=Check it');
    expect(planBody({ ...d }, p.tiers)).toMatchObject({ names: ['a'], tiers: [{ postChecks: ['Check it'] }] });
  });

  it('validates the fields', () => {
    const f = Object.fromEntries(planFields().map((x) => [x.name, x]));
    expect(nameError('web-1')).toBeNull();
    expect(nameError('Web')).toBeTruthy();
    expect(f.namespace.validate('all')).toBeTruthy();
    expect(f.rpoMinutes.validate('0')).toBeTruthy();
    expect(f.rpoMinutes.validate('1440')).toBeNull();
    expect(f.restoreTestDays.validate('366')).toBeTruthy();
    expect(f.tiers.required).toBe(false);
    expect(parseSelector('a=b, c=d')).toEqual({ a: 'b', c: 'd' });
  });
});

describe('DR wording', () => {
  it('words durations plainly', () => {
    expect(humanMinutes(5)).toBe('5 min');
    expect(humanMinutes(125)).toBe('2 h 5 min');
    expect(humanMinutes(3 * 1440 + 120)).toBe('3 d 2 h');
    expect(humanSeconds(null)).toBe('—');
    expect(humanSeconds(12)).toBe('12 s');
    expect(humanSeconds(125)).toBe('2 min 5 s');
  });

  it('headlines readiness and never promotes unknown to pass', () => {
    expect(statusInfo('unknown').tone).toBe('warn');
    expect(statusInfo('weird').label).toBe('Unknown');
    const r = { status: 'unknown', summary: { pass: 1, fail: 0, unknown: 2 }, rpoMinutes: 60, rtoMinutes: 30 };
    expect(readinessHeadline(r)).toBe('Not known to be ready: 1 machine(s) pass, 0 fail, 2 unknown. RPO 1 h, RTO 30 min.');
  });

  it('describes a restore test and its history without inventing numbers', () => {
    const preview = { lines: [
      { machine: 'a', verdict: 'will_test', backup: 'a-b1', copy: 'drtest-web-1', reason: '' },
      { machine: 'b', verdict: 'refused', reason: 'No successful backup to restore' },
    ] };
    expect(testableCount(preview)).toBe(1);
    expect(testLines(preview)).toEqual([
      'a: would restore a-b1 into drtest-web-1, start it, measure, then delete it',
      'b: refused (No successful backup to restore)',
    ]);
    const rows = runRows({ id: 'r1', machines: [
      { machine: 'a', outcome: 'passed', restoreSeconds: 40, startSeconds: 20, measuredRtoSeconds: 60, cleanup: 'deleted' },
      { machine: 'b', outcome: 'failed', reason: 'timed out', cleanup: 'deleted' },
    ] });
    expect(rows[0]).toMatchObject({ outcome: 'Passed', measured: '60 s', cleanup: 'deleted' });
    expect(rows[1]).toMatchObject({ outcome: 'FAILED', measured: '—', reason: 'timed out' });
  });

  it('maps a plan to a row', () => {
    expect(mapPlan({ name: 'web', namespace: 'prod', rpoMinutes: 60, rtoMinutes: 30 })).toMatchObject({ id: 'web', ns: 'prod', rpo: '1 h', rto: '30 min' });
  });
});

describe('DR plan API calls', () => {
  const calls = [];
  const spy = () => vi.spyOn(globalThis, 'fetch').mockImplementation((url, opts) => {
    calls.push([String(url), opts?.method || 'GET', opts?.body]);
    return Promise.resolve(new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }));
  });

  it('uses the plan routes, and a dry run is the default for the test', async () => {
    const f = spy();
    calls.length = 0;
    await api.listDrPlans();
    await api.drReadiness('web');
    await api.drRunbook('web');
    await api.drRuns('web');
    await api.previewDrTest('web');
    expect(calls.map((c) => `${c[1]} ${c[0].replace(/^.*\/api\/v1/, '')}`)).toEqual([
      'GET /dr/plans', 'GET /dr/plans/web/readiness', 'GET /dr/plans/web/runbook', 'GET /dr/plans/web/runs', 'POST /dr/plans/web/test',
    ]);
    expect(JSON.parse(calls[4][2])).toEqual({ dryRun: true });
    f.mockRestore();
  });

  it('a real test and a delete go through confirmDestroy only', async () => {
    const f = spy();
    calls.length = 0;
    expect(Object.keys(api)).not.toContain('runDrTest');
    expect(Object.keys(api)).not.toContain('deleteDrPlan');
    const ask = vi.fn().mockResolvedValue(false);
    expect(await confirmDestroy({ title: 't', message: 'm' }, (d) => d.runDrTest('web', 'web'), { ask })).toBe(false);
    expect(calls).toEqual([]);
    await destructiveApi.runDrTest('web', 'web');
    await destructiveApi.deleteDrPlan('web');
    expect(JSON.parse(calls[0][2])).toEqual({ dryRun: false, confirm: 'web' });
    expect(calls[1][1]).toBe('DELETE');
    f.mockRestore();
  });
});

describe('DR plans in the console', () => {
  it('is on the Storage and network page', () => {
    expect(NAV.find((g) => g.g === 'Storage and network').items.some((i) => i[0] === 'drplans')).toBe(true);
    expect(RES_META.drplans).toBeUndefined();
  });
});
