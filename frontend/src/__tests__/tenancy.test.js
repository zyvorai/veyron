import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy, deletePrompt } from '../destructive.js';
import { automationRows, groupRows, tenancyNote, tenantQuota, tenantRows } from '../tenancy.js';
import { NAV, pageGroup } from '../resources.js';

describe('tenancy rows', () => {
  it('shows a tenant with its quota and namespaces, and dashes for what is missing', () => {
    const [t] = tenantRows([{ id: 'acme', owner_email: 'a@x.io', namespaces: ['tenant-acme'], cpu_quota: '20', memory_quota: '64Gi', max_vms: 50 }]);
    expect(t).toMatchObject({ name: 'acme', owner: '—', email: 'a@x.io', namespaces: 'tenant-acme', quota: '20 CPU, 64Gi, 50 machines' });
    expect(tenantRows(undefined)).toEqual([]);
  });

  it('builds the create body from trimmed form values', () => {
    expect(tenantQuota({ id: ' acme ', owner: ' bob ', email: ' b@x.io ' })).toEqual({
      id: 'acme', display_name: 'acme', owner: 'bob', owner_email: 'b@x.io',
    });
  });

  it('lists group members and the recorded role', () => {
    expect(groupRows([{ name: 'ops', members: ['a', 'b'], role: 'write' }, { name: 'empty' }])).toEqual([
      { id: 'ops', name: 'ops', members: 'a, b', role: 'write' },
      { id: 'empty', name: 'empty', members: '—', role: '—' },
    ]);
  });

  it('never presents a stored rule or workflow as having run', () => {
    const rows = automationRows([
      { name: 'r', trigger: { Schedule: { cron: '* * * * *' } }, enabled: false, engine: 'plan-only', executed: false },
      { name: 'w', template: 'maintenance', steps: [1, 2], trigger: undefined, engine: 'plan-only', executed: false },
    ]);
    expect(rows[0]).toMatchObject({ trigger: 'Schedule', state: 'Disabled', engine: 'Plan-only (not executed)' });
    expect(rows[1]).toMatchObject({ template: 'maintenance', steps: 2, engine: 'Plan-only (not executed)' });
    expect(tenancyNote.engine).toMatch(/no executor/);
  });
});

describe('tenancy deletes go through the confirmation door', () => {
  it('keeps the delete calls off `api`', () => {
    for (const k of ['deleteTenant', 'deleteGroup', 'removeGroupMember', 'deleteAutomationRule', 'deleteWorkflow']) {
      expect(destructiveApi[k], k).toBeTypeOf('function');
      expect(api[k], k).toBeUndefined();
    }
  });

  it('calls nothing on cancel and the one API on confirm', async () => {
    const spy = vi.spyOn(destructiveApi, 'deleteGroup').mockResolvedValue({});
    const prompt = deletePrompt('group', [{ name: 'ops' }]);
    await confirmDestroy(prompt, (d) => d.deleteGroup('ops'), { ask: async () => false });
    expect(spy).not.toHaveBeenCalled();
    await confirmDestroy(prompt, (d) => d.deleteGroup('ops'), { ask: async () => true });
    expect(spy).toHaveBeenCalledWith('ops');
    spy.mockRestore();
  });
});

describe('navigation', () => {
  it('lists the page under Security', () => {
    expect(pageGroup('tenancy')).toBe('Security');
    expect(NAV.find((g) => g.g === 'Security').items.some(([id]) => id === 'tenancy')).toBe(true);
  });
});
