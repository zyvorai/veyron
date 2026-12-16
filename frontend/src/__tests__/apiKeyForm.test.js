import { describe, expect, it } from 'vitest';
import { groupsError, keyRequest, keySummary } from '../apiKeyForm.js';

describe('API key form', () => {
  it('builds the request with namespaces and route groups', () => {
    expect(keyRequest({ name: ' ci ', role: 'write', days: '30', scopes: 'a, b,', groups: 'costs, vms:read' })).toEqual({
      name: 'ci', role: 'write', expires_in_days: 30, scopes: ['a', 'b'], route_groups: ['costs', 'vms:read'],
    });
    expect(keyRequest({ name: 'x', role: 'readonly', days: '1' }).route_groups).toEqual([]);
  });

  it('rejects unknown groups before sending', () => {
    expect(groupsError('')).toBeNull();
    expect(groupsError('costs, vms:read')).toBeNull();
    expect(groupsError('costs, everything')).toMatch(/Unknown group: everything/);
  });

  it('summarises scopes, groups and expiry', () => {
    expect(keySummary({ role: 'write', status: 'active', scopes: ['a'], route_groups: ['costs'], expires_at: '2027-01-02T00:00:00Z' }))
      .toBe('write · active · a · routes: costs · expires 2027-01-02');
    expect(keySummary({ role: 'readonly', status: 'expired' })).toBe('readonly · expired · all namespaces · all routes · no expiry');
  });
});
