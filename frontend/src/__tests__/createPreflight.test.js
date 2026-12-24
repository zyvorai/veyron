import { describe, expect, it } from 'vitest';
import { buildPreflightBody, formatCost, formatQuotaAmount, hasWarning, preflightKey, summarizePreflight } from '../createPreflight.js';

const node = (name, fits, msg = '') => ({ node: name, fits, reasons: fits ? [] : [{ code: 'X', message: msg }] });

describe('buildPreflightBody', () => {
  it('carries size, disk, template and namespace only', () => {
    const b = buildPreflightBody({ name: 'a', template: 'ubuntu-24.04', cpus: 2, memory: '4Gi', diskSize: '30Gi', sshKey: 'ssh-ed25519 AAA', cloudConfig: 'x' }, 'team-a');
    expect(b).toEqual({ namespace: 'team-a', template: 'ubuntu-24.04', cpus: 2, memory: '4Gi', disk_size: '30Gi' });
  });
  it('sends an instance type instead of cpus and memory', () => {
    const b = buildPreflightBody({ template: 't', instanceType: 'u1.large' });
    expect(b.instance_type).toBe('u1.large');
    expect(b.cpus).toBeUndefined();
  });
  it('same inputs give the same key whatever the key order', () => {
    expect(preflightKey({ a: 1, b: 2 })).toBe(preflightKey({ b: 2, a: 1 }));
  });
});

describe('summarizePreflight', () => {
  const cost = { available: false, monthly: null, note: 'No list price: nothing configured.' };
  it('says nothing without an answer', () => expect(summarizePreflight(null)).toEqual([]));
  it('reports the nodes that fit', () => {
    const l = summarizePreflight({ nodes: [node('a', true), node('b', false, 'full')], quotas: [], cost });
    expect(l[0]).toMatchObject({ tone: 'ok', text: 'Fits on 1 of 2 nodes.' });
    expect(hasWarning(l)).toBe(false);
  });
  it('warns with each node reason when none fits', () => {
    const l = summarizePreflight({ nodes: [node('a', false, 'Not enough free CPU'), node('b', false, 'The node is cordoned')], quotas: [], cost });
    expect(l[0].tone).toBe('warn');
    expect(l[0].detail).toEqual(['a: Not enough free CPU', 'b: The node is cordoned']);
  });
  it('does not claim a check when nodes could not be read', () => {
    expect(summarizePreflight({ nodes: null, quotas: [], cost })[0].tone).toBe('info');
  });
  it('shows quota left, and the server message when over', () => {
    const ok = { quota: 'q', resource: 'cpu', fits: true, remaining: 4000, message: 'm' };
    const over = { quota: 'q', resource: 'memory', fits: false, remaining: 0, message: 'Quota q is 2048 over' };
    const l = summarizePreflight({ nodes: [node('a', true)], quotas: [ok, over], cost });
    expect(l[1].text).toBe('Quota q: 4 vCPU of cpu left.');
    expect(l[2]).toMatchObject({ tone: 'warn', text: 'Quota q is 2048 over' });
  });
  it('never invents a price', () => {
    const l = summarizePreflight({ nodes: [], quotas: [], cost });
    expect(l.at(-1).text).toBe('Cost: No list price');
  });
});

describe('formatters', () => {
  it('formats amounts', () => {
    expect(formatQuotaAmount('cpu', 2500)).toBe('2.5 vCPU');
    expect(formatQuotaAmount('memory', 4096)).toBe('4 GiB');
    expect(formatQuotaAmount('memory', 1536)).toBe('1536 MiB');
    expect(formatQuotaAmount('vms', 1)).toBe('1 machine');
  });
  it('formats cost with currency', () => {
    expect(formatCost({ available: true, monthly: 177.2, currency: 'EUR' })).toMatch(/177\.20 EUR\/month/);
    expect(formatCost(null)).toBe('No list price');
    expect(formatCost({ available: true, monthly: null })).toBe('No list price');
  });
});
