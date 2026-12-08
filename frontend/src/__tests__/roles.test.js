import { describe, it, expect } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { normRole, canMutate, canAct, RoleContext } from '../roles.js';
import { RES_META } from '../resources.js';
import { VmRelay } from '../VmExtras.jsx';

describe('roles', () => {
  it('fails closed to readonly for unknown or missing roles', () => {
    expect(normRole(undefined)).toBe('readonly');
    expect(normRole('root')).toBe('readonly');
    expect(normRole('ADMIN')).toBe('admin');
  });

  it('readonly cannot mutate or open a console, only read logs', () => {
    expect(canMutate('readonly')).toBe(false);
    expect(canAct('readonly', 'stop')).toBe(false);
    expect(canAct('readonly', 'console')).toBe(false);
    expect(canAct('readonly', 'logs')).toBe(true);
  });

  it('write can mutate but not admin-only actions', () => {
    expect(canMutate('write')).toBe(true);
    expect(canAct('write', 'stop')).toBe(true);
    expect(canAct('write', 'cordon')).toBe(false);
    expect(canAct('write', 'restore')).toBe(false);
  });

  it('hides from write what the server keeps for administrators', () => {
    expect(canAct('write', 'capture')).toBe(false);
    expect(canAct('write', 'reclaim')).toBe(false);
    expect(canAct('write', 'delete', RES_META.images)).toBe(false);
    expect(canAct('write', 'delete', RES_META.vms)).toBe(true);
    expect(canAct('write', 'console')).toBe(true);
  });

  it('shows network access read-only to non-administrators', () => {
    const page = (role) =>
      renderToStaticMarkup(createElement(RoleContext.Provider, { value: role }, createElement(VmRelay, { row: { name: 'a', status: 'Running' } })));
    expect(page('write')).toContain('Administrator only');
    expect(page('admin')).not.toContain('Administrator only');
  });

  it('admin can do everything', () => {
    expect(canAct('admin', 'cordon')).toBe(true);
    expect(canAct('admin', 'restore')).toBe(true);
  });
});
