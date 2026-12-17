import { describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import {
  WINDOWS, breachRows, budgetText, burnText, cellInfo, coverageLine, downtimeText, duration, pairsError, parseTargetPairs, rowsFor,
  shortWindows, statusInfo, targetError, targetsBody, targetsFields,
} from '../sla.js';
import { CHAPTER_PAGES, FULL_BLEED_PAGES, NAV } from '../resources.js';

const score = (over = {}) => ({
  availabilityPct: 99.95, coveragePct: 100, upSeconds: 100, downSeconds: 30, excludedSeconds: 0, targetPct: 99.9,
  allowedDownSeconds: 86, errorBudgetUsedPct: 50, burnRate: 0.5, status: 'met', ...over,
});

describe('SLA cells', () => {
  it('shows the coverage next to every number and says "No data" instead of a figure it does not have', () => {
    expect(cellInfo(score())).toMatchObject({ value: '99.95%', coverage: '100% covered', status: { label: 'Met', tone: 'ok' } });
    const none = cellInfo(score({ availabilityPct: null, coveragePct: 0, status: 'no_data' }));
    expect(none.value).toBe('No data');
    expect(none.coverage).toBe('0% covered');
    expect(cellInfo(undefined).value).toBe('—');
    expect(cellInfo(score({ coveragePct: 30, status: 'low_coverage' })).status.label).toBe('Low coverage');
    expect(statusInfo('breached').tone).toBe('err');
    expect(statusInfo('weird').label).toBe('weird');
  });

  it('words burn, budget and downtime, and flags an overspent budget', () => {
    expect(burnText(score())).toBe('0.5×');
    expect(burnText(score({ burnRate: null }))).toBe('—');
    expect(budgetText(score())).toBe('50%');
    expect(budgetText(score({ errorBudgetUsedPct: 4170 }))).toBe('4170% (overspent)');
    expect(budgetText(score({ errorBudgetUsedPct: null }))).toBe('—');
    expect(downtimeText(score({ downSeconds: 3600, allowedDownSeconds: 86 }))).toBe('1h of 86s allowed');
    expect(duration(0)).toBe('0s');
    expect(duration(90)).toBe('90s');
    expect(duration(300)).toBe('5m');
    expect(duration(90000)).toBe('25h');
    expect(duration(400000)).toBe('5d');
  });

  it('builds rows for every window and the breach list', () => {
    const rows = rowsFor([
      { scope: 'group', name: 'web', targetPct: 99.9, machines: 2, windows: { '24h': score(), '7d': score({ status: 'breached' }) } },
      { scope: 'machine', namespace: 'prod', name: 'a', targetPct: 99.9, machines: 1, windows: {} },
    ]);
    expect(rows[0].cells.map((c) => c.window)).toEqual(WINDOWS);
    expect(rows[0].cells[2].value).toBe('—');
    expect(rows[1].name).toBe('prod/a');
    const report = {
      breaches: [{ scope: 'group', name: 'web', window: '7d', availabilityPct: 98, targetPct: 99.9, coveragePct: 80, burnRate: 20, errorBudgetUsedPct: 2000 }],
      windows: [{ name: '24h', historyLimited: false, coveragePct: 100, gapCount: 0 }, { name: '30d', historyLimited: true, coveragePct: 20, gapCount: 1 }],
    };
    expect(breachRows(report)[0]).toMatchObject({ name: 'web', window: '7d', available: '98%', burn: '20×', budget: '2000%' });
    expect(shortWindows(report)).toEqual(['30d']);
    expect(coverageLine(report.windows[1])).toBe('30d: 20% covered, 1 gap');
    expect(coverageLine(report.windows[0])).toBe('24h: 100% covered');
  });
});

describe('SLA targets form', () => {
  it('accepts percentages between 50 and 100 only', () => {
    expect(targetError('99.9')).toBeNull();
    expect(targetError('100')).toBeTruthy();
    expect(targetError('50')).toBeTruthy();
    expect(targetError('abc')).toBeTruthy();
    expect(targetError('')).toBeTruthy();
  });

  it('parses NAME=PERCENT pairs and names the wrong one', () => {
    expect(parseTargetPairs('web=99.95, db=99.99')).toEqual({ web: 99.95, db: 99.99 });
    expect(parseTargetPairs('')).toEqual({});
    expect(() => parseTargetPairs('web')).toThrow(/NAME=PERCENT/);
    expect(() => parseTargetPairs('web=101')).toThrow(/web/);
    expect(pairsError('web=99')).toBeNull();
    expect(pairsError('web=x')).toBeTruthy();
  });

  it('round-trips the targets through the form', () => {
    const t = { default: 99.9, groups: { web: 99.95 }, tenants: {} };
    const fields = targetsFields(t);
    const form = Object.fromEntries(fields.map((f) => [f.name, f.defaultValue]));
    expect(targetsBody(form)).toEqual({ default: 99.9, groups: { web: 99.95 }, tenants: {} });
  });
});

describe('SLA in the console', () => {
  it('is under Operations and a full-bleed chapter page', () => {
    const ops = NAV.find((g) => g.g === 'Operations');
    expect(ops.items.some((i) => i[0] === 'sla')).toBe(true);
    expect(ops.items.some((i) => i[0] === 'statuspage')).toBe(true);
    for (const id of ['sla', 'statuspage']) {
      expect(CHAPTER_PAGES.has(id)).toBe(true);
      expect(FULL_BLEED_PAGES.has(id)).toBe(true);
    }
  });

  it('calls the report and targets routes', async () => {
    const calls = [];
    const f = vi.spyOn(globalThis, 'fetch').mockImplementation((url, opts) => {
      calls.push(`${opts?.method || 'GET'} ${String(url).replace(/^.*\/api\/v1/, '')}`);
      return Promise.resolve(new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }));
    });
    await api.slaReport(50);
    await api.slaTargets();
    await api.saveSlaTargets({ default: 99.9, groups: {}, tenants: {} });
    expect(calls).toEqual(['GET /sla/report?limit=50', 'GET /sla/targets', 'PUT /sla/targets']);
    f.mockRestore();
  });
});
