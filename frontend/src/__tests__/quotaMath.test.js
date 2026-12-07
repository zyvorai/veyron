import { describe, expect, it } from 'vitest';
import {
  belowUsage, fieldKey, FIELDS, formFromHard, hardFromForm, lrFormFromItem, lrItemFromForm, parseQty, usageBars, validateForm, validateLrForm,
} from '../quotaMath.js';

describe('parseQty', () => {
  it('reads Kubernetes quantities', () => {
    expect(parseQty('2')).toBe(2);
    expect(parseQty('500m')).toBeCloseTo(0.5);
    expect(parseQty('1Gi')).toBe(2 ** 30);
    expect(parseQty('1024Mi')).toBe(parseQty('1Gi'));
    expect(parseQty('1.5Gi')).toBe(1.5 * 2 ** 30);
  });
  it('rejects bad and negative input', () => {
    for (const bad of ['', '-1', 'abc', '1x', '1..2', null]) expect(parseQty(bad)).toBeNaN();
  });
});

describe('form <-> hard', () => {
  const hard = { 'limits.cpu': '20', 'limits.memory': '64Gi', 'count/virtualmachines.kubevirt.io': '5', pods: '10' };
  it('round-trips and preserves keys the form does not edit', () => {
    const form = formFromHard(hard);
    expect(form.cpu).toBe('20');
    expect(form.vms).toBe('5');
    expect(hardFromForm(form, hard)).toEqual(hard);
  });
  it('writes to the existing alternate count key, not a second one', () => {
    expect(fieldKey(FIELDS.find((f) => f.id === 'vms'), hard)).toBe('count/virtualmachines.kubevirt.io');
    const next = hardFromForm({ ...formFromHard(hard), vms: '8' }, hard);
    expect(next['count/virtualmachines.kubevirt.io']).toBe('8');
    expect('count/machines.kairon.zyvor.dev' in next).toBe(false);
  });
  it('clearing a field removes its limit', () => {
    expect('limits.cpu' in hardFromForm({ ...formFromHard(hard), cpu: '' }, hard)).toBe(false);
  });
});

describe('validateForm', () => {
  it('flags negatives, syntax, fractions of a count, and required tenant keys', () => {
    const e = validateForm({ cpu: '-1', memory: 'lots', vms: '1.5', gpu: '', storage: '2Ti', pvcs: '' }, { required: ['gpu'] });
    expect(e.cpu).toMatch(/negative/);
    expect(e.memory).toMatch(/valid/);
    expect(e.vms).toMatch(/whole/);
    expect(e.gpu).toMatch(/Required/);
    expect(e.storage).toBeUndefined();
  });
});

describe('belowUsage / usageBars', () => {
  const hard = { 'limits.cpu': '10', 'count/machines.kairon.zyvor.dev': '4' };
  const used = { 'limits.cpu': '6000m', 'count/machines.kairon.zyvor.dev': '4' };
  it('detects limits under current usage across units', () => {
    const low = belowUsage({ cpu: '4', vms: '4' }, used, hard);
    expect(low).toEqual([{ id: 'cpu', label: 'CPU', limit: '4', used: '6000m' }]);
    expect(belowUsage({ cpu: '6' }, used, hard)).toEqual([]);
  });
  it('maps usage to bars with levels', () => {
    const bars = usageBars(hard, used);
    expect(bars.map((b) => [b.id, b.pct, b.level])).toEqual([['cpu', 60, 'ok'], ['vms', 100, 'full']]);
    expect(usageBars({ 'limits.memory': '10Gi' }, { 'limits.memory': '9Gi' })[0].level).toBe('warn');
    expect(usageBars({ 'limits.cpu': '0' }, {})[0].pct).toBe(0);
  });
});

describe('limit range form', () => {
  it('keeps resources the form does not touch and validates ordering', () => {
    const base = { type: 'Container', max: { cpu: '2', 'ephemeral-storage': '1Gi' } };
    const form = { ...lrFormFromItem(base), 'default.cpu': '500m', 'defaultRequest.cpu': '250m' };
    const item = lrItemFromForm(form, base);
    expect(item.max).toEqual({ cpu: '2', 'ephemeral-storage': '1Gi' });
    expect(item.default).toEqual({ cpu: '500m' });
    expect(validateLrForm(form)).toEqual([]);
    expect(validateLrForm({ ...form, 'default.cpu': '4' })[0]).toMatch(/default must not exceed max/);
    expect(validateLrForm({ 'min.memory': 'x' })[0]).toMatch(/valid/);
  });
});

import { quotaHero } from '../quotaMath.js';
describe('quotaHero', () => {
  it('does not count namespaces without a quota as quotas', () => {
    expect(quotaHero([{ noQuota: true }, { noQuota: true }])).toEqual([[0, 'quotas'], [2, 'namespaces without a quota']]);
    expect(quotaHero([{ name: 'q' }, { noQuota: true }])[0][0]).toBe(1);
  });
});
