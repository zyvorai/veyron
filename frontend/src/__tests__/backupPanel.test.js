import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { Inspector } from '../Inspector.jsx';
import { mapBackup } from '../api.js';
import { backupActionBlock, backupChoices } from '../backups.js';
import { normalizeField, validateForm } from '../dialogCore.js';
import { RES_META } from '../resources.js';
import { SC } from '../status.jsx';

const raw = { name: 'b1', namespace: 'default', vm_name: 'web', status: 'Running', stored_on: 'Node n1', size_bytes: 2097152, consistency: 'Crash-consistent (the guest was not frozen)', message: 'copying' };

describe('backup panel', () => {
  const row = mapBackup(raw, 0);
  const html = renderToStaticMarkup(createElement(Inspector, { res: RES_META.backups, row, role: 'admin' }));

  it('says where the copy is, how big, how consistent and why', () => {
    for (const text of ['Node n1', '2 Mi', 'Crash-consistent', 'copying']) expect(html).toContain(text);
  });

  it('does not show a copy in progress as healthy', () => {
    expect(row.status).toBe('In progress');
    expect(SC[row.status]).not.toBe(SC.Succeeded);
  });

  it('offers neither restore nor run while the copy is being taken', () => {
    expect(backupActionBlock('run', row)).toMatch(/still being taken/);
    expect(backupActionBlock('restore', row)).toMatch(/finished/);
    expect(backupActionBlock('delete', row)).toBe('');
    expect(backupActionBlock('run', { status: 'Succeeded' })).toBe('');
    expect(backupActionBlock('restore', { status: 'Succeeded' })).toBe('');
    expect(html.match(/<button[^>]*disabled=""/g)).toHaveLength(2);
  });

  it('shows nothing it was not told', () => {
    expect(mapBackup({ name: 'b', status: 'Pending' }, 0)).toMatchObject({ storedOn: '—', consistency: '—', size: '—' });
  });
});

describe('back up a machine', () => {
  it('preselects no machine and refuses an empty choice', () => {
    const options = backupChoices([{ ns: 'default', name: 'web' }]);
    expect(options[0].value).toBe('');
    const field = normalizeField({ name: 'target', options, defaultValue: '', validate: (v) => (v ? '' : 'Choose a machine.') });
    expect(field.options).toBe(options);
    expect(validateForm([field], { target: '' })).toMatchObject({ ok: false, errors: { target: expect.any(String) } });
  });
});
