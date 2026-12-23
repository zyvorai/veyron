import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { backupRestorePlan, deletePlan, hostPrompt, powerPrompt } from '../destructive.js';
import { healSummary } from '../pages.jsx';
import { lifecycleWarning } from '../VmExtras.jsx';

const src = (f) => readFileSync(fileURLToPath(new URL(`../${f}`, import.meta.url)), 'utf8');
const web = { name: 'web', ns: 'default' };

describe('power and host actions are asked about', () => {
  it('asks before stop and restart, listing every machine', () => {
    for (const a of ['stop', 'restart']) {
      const p = powerPrompt(a, [web, { name: 'db' }]);
      expect(p.message).toContain('web');
      expect(p.message).toContain('db');
      expect(p.message).toMatch(/disk is kept/);
    }
    for (const a of ['start', 'pause', 'unpause']) expect(powerPrompt(a, [web])).toBeNull();
  });

  it('says what happens to the machines on a host', () => {
    expect(hostPrompt('cordon', [{ name: 'n1' }]).message).toMatch(/keep running/);
    expect(hostPrompt('reboot', [{ name: 'n1' }]).message).toMatch(/goes down/);
    expect(hostPrompt('uncordon', [{ name: 'n1' }]).message).toContain('n1');
  });

  it('the app asks before it sends a power or cordon request', () => {
    const app = src('App.jsx');
    expect(app.indexOf('powerPrompt(a, targets)')).toBeLessThan(app.indexOf('await runPower(a, targets)'));
    expect(app.indexOf('hostPrompt(a, targets)')).toBeLessThan(app.indexOf('await api.cordonNode'));
    expect(src('Maintenance.jsx').indexOf('End maintenance on')).toBeLessThan(src('Maintenance.jsx').indexOf('await api.maintenanceExit'));
  });
});

describe('backup restore', () => {
  const backup = { name: 'b1', ns: 'default', vm: 'web', status: 'Succeeded' };
  const halted = [{ ...web, status: 'Halted' }];

  it('says which disks are replaced, where from, and that checkpoints go', () => {
    const p = backupRestorePlan([backup], halted);
    expect(p.error).toBeUndefined();
    expect(p.title).toContain('default/web');
    expect(p.message).toMatch(/are replaced/);
    expect(p.message).toMatch(/deletes the machine’s checkpoints/);
    // Where the copy lives differs (node, or a backup target); the panel says which.
    expect(p.message).not.toMatch(/node/);
    expect(p.message).not.toMatch(/may be overwritten/);
  });

  it('refuses what the server would refuse', () => {
    expect(backupRestorePlan([backup], [{ ...web, status: 'Running' }]).error).toMatch(/Stop default\/web first/);
    expect(backupRestorePlan([backup], [{ ...web, status: 'Stopped' }]).error).toMatch(/halted/);
    expect(backupRestorePlan([backup], [{ name: 'other', ns: 'default', status: 'Halted' }]).error).toMatch(/no longer exists/);
    expect(backupRestorePlan([{ ...backup, status: 'Failed' }], halted).error).toMatch(/only a finished backup/);
    expect(backupRestorePlan([backup, { ...backup, name: 'b2' }], halted).error).toMatch(/one backup per machine/);
  });

  it('describes deletes honestly', () => {
    expect(deletePlan('backups', [backup]).message).toMatch(/machine itself is not changed/);
    expect(deletePlan('vms', [web]).message).toMatch(/Volume claims it uses are kept/);
  });
});

describe('automatic deletion', () => {
  it('warns when a lifecycle can delete the machine', () => {
    expect(lifecycleWarning({ action: 'Pause', idleMin: '', maxHours: '4' }, 'web').message).toMatch(/delete web 4 hour/);
    expect(lifecycleWarning({ action: 'Delete', idleMin: '30', maxHours: '' }, 'web').message).toMatch(/30 idle/);
    expect(lifecycleWarning({ action: 'Pause', idleMin: '30', maxHours: '' }, 'web')).toBeNull();
  });
});

describe('self-healing result', () => {
  it('names the machines that were not restarted', () => {
    const text = healSummary({ healed: 1, unhealthy: 2, actions: [{ namespace: 'a', vm: 'x', error: 'boom' }, { healed: true }] });
    expect(text).toContain('1 of 2');
    expect(text).toContain('a/x: boom');
  });
});

describe('delete safety net', () => {
  it('says what is lost and points at stopping instead', () => {
    const m = deletePlan('vms', [{ name: 'web', ns: 'default' }]).message;
    expect(m).toMatch(/local disks/);
    expect(m).toMatch(/snapshots/);
    expect(m).toMatch(/Stop it instead/);
  });
});
