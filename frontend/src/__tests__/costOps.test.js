import { describe, it, expect } from 'vitest';
import {
  groupBy, parseThresholds, scopeText, budgetBody, findingRows, chargebackRows, utilisationNotice, thresholdsText, scopeLabel,
} from '../costOps.js';

const money = (v) => `$${Number(v).toFixed(2)}`;

describe('chargeback grouping', () => {
  it('passes namespace and tenant through and builds a label key', () => {
    expect(groupBy('tenant')).toEqual({ value: 'tenant' });
    expect(groupBy('label', ' team ')).toEqual({ value: 'label:team' });
  });
  it('refuses a label grouping without a key', () => {
    expect(groupBy('label', '  ').error).toMatch(/label key/);
  });
  it('lists each group with how many machines run, and never a made-up total', () => {
    const rows = chargebackRows({ lines: [{ group: 'dev', running: 1, machines: 2, cpu_cost: 1, memory_cost: 2, storage_cost: 3, total_cost: 6, share_percent: 100 }] }, money);
    expect(rows[0]).toMatchObject({ group: 'dev', machines: '1 of 2 running', total: '$6.00', share: '100%' });
    expect(chargebackRows(undefined, money)).toEqual([]);
  });
});

describe('budget form', () => {
  it('parses thresholds and rejects nonsense', () => {
    expect(parseThresholds('100, 50 80 50').values).toEqual([50, 80, 100]);
    expect(parseThresholds('').values).toEqual([]);
    expect(parseThresholds('0').error).toBeTruthy();
    expect(parseThresholds('abc').error).toBeTruthy();
    expect(parseThresholds('250').error).toBeTruthy();
  });
  it('builds scope text per type', () => {
    expect(scopeText('all', '')).toEqual({ value: 'all' });
    expect(scopeText('namespace', 'dev')).toEqual({ value: 'namespace:dev' });
    expect(scopeText('label', 'team=red')).toEqual({ value: 'label:team=red' });
    expect(scopeText('label', 'team').error).toMatch(/team=red/);
    expect(scopeText('tenant', '').error).toBeTruthy();
  });
  it('builds a request body or names the first problem', () => {
    const ok = budgetBody({ name: 'dev', type: 'namespace', value: 'dev', limit: '500', thresholds: '50, 100' });
    expect(ok.body).toEqual({ name: 'dev', scope: 'namespace:dev', monthly_limit: 500, thresholds: [50, 100] });
    expect(budgetBody({ name: 'dev', type: 'all', limit: '5', thresholds: '' }).body).not.toHaveProperty('thresholds');
    expect(budgetBody({ name: 'Bad', type: 'all', limit: '5' }).error).toMatch(/name/);
    expect(budgetBody({ name: 'ok', type: 'all', limit: '0' }).error).toMatch(/limit/);
  });
  it('marks thresholds that already alerted this month', () => {
    expect(thresholdsText({ thresholds: [80, 100], alerted_this_month: [80] })).toBe('80% (alerted), 100%');
    expect(scopeLabel('namespace:dev')).toBe('namespace: dev');
    expect(scopeLabel('all')).toBe('Everything');
  });
});

describe('waste findings', () => {
  it('labels kinds and keeps the evidence note', () => {
    const rows = findingRows([{ kind: 'orphaned_volume', namespace: 'dev', name: 'v', current: '10 GiB', suggested: null, monthly_savings: 0.73, confidence: 'high', basis: 'no owner' }], money);
    expect(rows[0]).toMatchObject({ kind: 'Orphaned volume', suggested: '—', saves: '$0.73', confidence: 'high', basis: 'no owner' });
    expect(findingRows(null, money)).toEqual([]);
  });
  it('says why idle machines are missing instead of showing an empty list as healthy', () => {
    expect(utilisationNotice({ available: false, reason: 'Set VEYRON_PROMETHEUS_URL.' })).toMatch(/VEYRON_PROMETHEUS_URL/);
    expect(utilisationNotice({ available: true })).toBeNull();
    expect(utilisationNotice(undefined)).toBeNull();
  });
});
