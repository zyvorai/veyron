import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { NAME_RULE, badNameChars, machineNameError, suggestMachineName } from '../machineName.js';
import { NameProblem } from '../pages.jsx';
import { BellList } from '../BellList.jsx';
import { backupTarget, backupTargetError } from '../backups.js';
import { mapBackup } from '../api.js';
import { RES_META } from '../resources.js';
import { unknownRoute } from '../routes.js';
import { attentionItems } from '../attention.js';

const render = (c, props) => renderToStaticMarkup(createElement(c, props));

describe('machine name', () => {
  it('rejects what was typed and offers a name that works', () => {
    expect(machineNameError('QA Bad_Name!')).toContain('lowercase letters, numbers and hyphens');
    expect(machineNameError('QA Bad_Name!')).toContain('"!"');
    expect(suggestMachineName('QA Bad_Name!')).toBe('qa-bad-name');
    expect(machineNameError('qa-bad-name')).toBe('');
    expect(machineNameError('qa-bad-name-')).toContain('Start and end');
    expect(machineNameError('a'.repeat(64))).toContain('63');
    expect(machineNameError('')).toBe('');
    expect(suggestMachineName('___')).toBe('');
  });
  it('names every rejected character, using the same rule text as the hint', () => {
    expect(badNameChars('a!b c_D!')).toEqual(['!', ' ', '_', 'D']);
    expect(machineNameError('web!')).toContain(NAME_RULE);
    expect(machineNameError('web!')).toContain('"!"');
    expect(machineNameError('my vm')).toContain('space');
    // Everything the validator lets through is a real DNS-label character.
    expect(badNameChars('web-01')).toEqual([]);
  });
  it('shows the reason next to the field', () => {
    const out = render(NameProblem, { error: machineNameError('Web'), fix: 'web', onFix() {} });
    expect(out).toContain('role="alert"');
    expect(out).toContain('Use “web”');
    expect(render(NameProblem, { error: '' })).toBe('');
  });
});

describe('notification bell', () => {
  it('lists what needs a look as something to open', () => {
    const out = render(BellList, { attention: [{ page: 'vms', id: 'default/web', title: 'Machine web is Failed', detail: 'default' }], notifications: [], onOpen: vi.fn() });
    expect(out).toContain('Machine web is Failed');
    expect(out).toContain('default · Open');
    expect(out).not.toContain('caught up');
  });
  it('says so when there is nothing', () => {
    expect(render(BellList, { attention: [], notifications: [], onOpen() {} })).toContain('caught up');
  });
});

describe('backups page', () => {
  it('can create a backup and does not promise schedules', () => {
    expect(RES_META.backups.canCreate).toBe(true);
    expect(RES_META.backups.empty).toBe('No backups yet.');
  });
  it('reads the machine to back up', () => {
    expect(backupTarget('prod/web')).toEqual({ namespace: 'prod', vm_name: 'web' });
    expect(backupTarget('web')).toEqual({ namespace: 'default', vm_name: 'web' });
    expect(backupTargetError('prod/web')).toBe('');
    expect(backupTargetError('a/b/c')).not.toBe('');
  });
  it('keeps namespace, creation time and failure reason of a backup', () => {
    const row = mapBackup({ name: 'b1', namespace: 'prod', vm_name: 'web', status: 'Failed', created_at: new Date(Date.now() - 120000).toISOString(), message: 'stop the VM first' }, 0);
    expect(row).toMatchObject({ ns: 'prod', target: 'web', age: '2m ago', reason: 'stop the VM first' });
  });
});

describe('overview and routes', () => {
  it('notices a route that names no page', () => {
    expect(unknownRoute('#/capacity')).toBe('capacity');
    expect(unknownRoute('#/vms')).toBe('');
    expect(unknownRoute('')).toBe('');
  });
  it('counts a failed snapshot, as the Snapshots page does', () => {
    expect(attentionItems({ snapshots: { rows: [{ id: 'default/s1', name: 's1', ns: 'default', status: 'Failed', age: '1h0m' }] } })[0].title).toBe('Snapshot s1 is Failed');
  });
});
