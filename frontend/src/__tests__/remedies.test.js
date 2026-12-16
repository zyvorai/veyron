import { describe, it, expect, vi } from 'vitest';
import { diagnose, errorRemedy, guestRemedy, remedyFor, splitByRole } from '../remedies.js';
import { runRemedy, POWER_CYCLE_TEXT, addS3Credentials } from '../remedyRun.js';
import { deletePlan, powerPrompt } from '../destructive.js';
import { attentionItems, controlFlag, needsLook } from '../attention.js';
import { overviewProblems } from '../overview.js';
import { ActionBar, eventText } from '../Inspector.jsx';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { mapMigration, mapVm } from '../api.js';

const NOPVC = 'machine has no PVC-backed spec.volumes to snapshot';
const QMP = 'QEMU control socket is missing: /run/fluxvm/x/qmp.sock was deleted while QEMU was running';
const vms = [{ ns: 'default', name: 'web', status: 'Running' }];
const caps = (over = {}) => ({
  machines: [{ namespace: 'default', name: 'web', mechanism: 'checkpoint', csi_snapshots: { available: false, missing: [] }, checkpoints: { available: true, missing: [] }, ...over }],
  fix: { snippet: 'kubectl apply -k csi', note: 'Needs a CSI driver.' },
});
const ids = (r) => r.actions.map((a) => a.id);
const snap = (over) => ({ ns: 'default', name: 's1', vm: 'web', status: 'Failed', reason: NOPVC, ...over });

describe('snapshot remedies', () => {
  it('offers a checkpoint, deletion and install steps for a disk snapshot with no volume', () => {
    const r = remedyFor('Snapshot', snap(), { vms, caps: caps() });
    expect(r.actions.map((a) => a.label)).toEqual(['Take a checkpoint instead', 'Delete the failed record']);
    expect(r.title).toMatch(/lives on its node/);
    expect(r.steps[0].command).toContain('csi');
  });

  it('offers no take button when the capability answer is unknown or the machine is gone', () => {
    expect(ids(remedyFor('Snapshot', snap(), { vms }))).toEqual(['delete-record']);
    const r = remedyFor('Snapshot', snap({ vm: 'old' }), { vms, caps: caps() });
    expect(ids(r)).toEqual(['delete-record']);
    expect(r.explain).toMatch(/no longer exists/);
  });

  it('starts a stopped machine first when that is what a checkpoint needs', () => {
    const c = caps({ mechanism: 'none', checkpoints: { available: false, missing: ['Running or Paused Machine'] } });
    expect(ids(remedyFor('Snapshot', snap(), { vms, caps: c }))[0]).toBe('start-vm');
  });

  it('is silent about a healthy snapshot', () => {
    expect(remedyFor('Snapshot', snap({ status: 'Ready' }), { vms })).toBeNull();
  });
});

describe('machine remedies', () => {
  it('power-cycles for a lost control socket even while the machine says Running', () => {
    const r = remedyFor('VirtualMachine', { ns: 'default', name: 'web', status: 'Running', message: QMP }, {});
    expect(r.actions[0]).toMatchObject({ id: 'power-cycle', why: 'qmp' });
    expect(r.steps[0].command).toContain('RuntimeDirectoryPreserve');
    expect(errorRemedy(`pause failed: ${QMP}`, { ns: 'default', name: 'web' }).actions[0].id).toBe('power-cycle');
  });

  it('says nothing about a healthy or a deliberately halted machine, and ignores progress messages', () => {
    for (const row of [{ status: 'Running' }, { status: 'Halted' }, { status: 'Running', message: 'copying the disk' }]) {
      expect(remedyFor('VirtualMachine', { name: 'web', ns: 'default', ...row })).toBeNull();
    }
  });

  it('offers Start after a restart that left the machine off', () => {
    const r = errorRemedy("Machine 'web' did not stop within 60 seconds", { ns: 'default', name: 'web' });
    expect(r.actions[0].id).toBe('start-vm');
  });

  it('keeps unknown server errors unexplained', () => {
    expect(diagnose('something odd')).toBeNull();
    expect(errorRemedy('something odd', {})).toBeNull();
  });

  it('carries the server message through the mappers', () => {
    expect(mapVm({ name: 'a', status: 'Error', message: 'boom' }, 0).message).toBe('boom');
    expect(mapMigration({ id: 'm', status: 'Failed', message: 'no node' }, 0).reason).toBe('no node');
  });
});

describe('a running machine FluxVM cannot control', () => {
  const row = { id: 'default/web', ns: 'default', name: 'web', status: 'Running', message: QMP };

  it('is on Overview with a power cycle, once, and behind the bell', () => {
    const items = overviewProblems({ vms: { rows: [row] } });
    expect(items).toHaveLength(1);
    expect(items[0].fix).toMatchObject({ action: 'power-cycle', ns: 'default' });
    expect(attentionItems({ vms: { rows: [row] } })[0].title).toMatch(/power-cycle/);
  });

  it('warns that Stop and Restart give the guest no clean shutdown', () => {
    expect(powerPrompt('restart', [row]).message).toMatch(/without a clean shutdown/);
    expect(powerPrompt('restart', [{ name: 'ok' }]).message).not.toMatch(/clean shutdown/);
  });

  it('turns Pause off, with the reason, and leaves Restart on', () => {
    const html = renderToStaticMarkup(createElement(ActionBar, { res: { kind: 'VirtualMachine', acts: ['pause', 'restart'] }, row, role: 'admin', shown: 4 }));
    expect(html).toMatch(/disabled=""[^>]*title="web needs a power cycle first[^>]*>(?:(?!<button).)*Pause/);
    expect(html).not.toMatch(/disabled=""[^>]*>(?:(?!<button).)*Restart/);
  });

  it('dates its events', () => {
    expect(eventText({ message: 'x', timestamp: '2026-01-02T03:04:05Z' })).toMatch(/^2026-01-02 03:04:05 UTC \(.*\) · x$/);
    expect(eventText({ message: 'x', timestamp: '' })).toBe('x');
  });

  it('does not leak the backend word None', () => {
    expect(eventText({ message: 'phase None → Running', timestamp: '' })).toBe('phase starting → Running');
    expect(eventText({ message: 'phase Running → Halted', timestamp: '' })).toBe('phase Running → Halted');
    expect(eventText({ message: 'None of the nodes fit', timestamp: '' })).toBe('None of the nodes fit');
  });
});

describe('Kairon condition RuntimeControllable=False', () => {
  const raw = (reason, message) => ({ name: 'web', namespace: 'default', status: 'Running', message: 'another note', control: { reason, message } });
  const lost = mapVm(raw('ControlSocketMissing', QMP), 0);
  const other = mapVm(raw('RuntimeError', 'snapshot restore failed: boom'), 0);

  it('flags the list, Overview, the bell and the VM page with a guided power cycle', () => {
    expect(controlFlag(lost)).toBe('Needs power cycle');
    expect(needsLook(lost)).toBe(true);
    expect(overviewProblems({ vms: { rows: [lost] } })).toMatchObject([{ fix: { action: 'power-cycle', ns: 'default' } }]);
    expect(attentionItems({ vms: { rows: [lost] } })[0].title).toMatch(/power-cycle/);
    const r = remedyFor('VirtualMachine', lost);
    expect(r.said).toBe(QMP);
    expect(r.actions[0]).toMatchObject({ id: 'power-cycle', why: 'qmp' });
  });

  it('shows any other runtime error without claiming the socket is gone', () => {
    expect(controlFlag(other)).toBe('Runtime error');
    expect(overviewProblems({ vms: { rows: [other] } })).toHaveLength(1);
    expect(overviewProblems({ vms: { rows: [other] } })[0].fix).toBeUndefined();
    expect(attentionItems({ vms: { rows: [other] } })[0].title).toMatch(/runtime error/);
    expect(remedyFor('VirtualMachine', other).actions[0]).toMatchObject({ id: 'power-cycle', why: 'error' });
    expect(powerPrompt('restart', [other]).message).not.toMatch(/clean shutdown/);
  });

  it('is quiet once Kairon sets the condition back', () => {
    const ok = mapVm({ name: 'web', namespace: 'default', status: 'Running' }, 0);
    expect(controlFlag(ok)).toBe('');
    expect(remedyFor('VirtualMachine', ok)).toBeNull();
  });
});

describe('other states', () => {
  it('never offers to cancel a finished migration, here or from the list', () => {
    const row = { ns: 'default', name: 'm1', vm: 'web', status: 'Failed', reason: '' };
    expect(ids(remedyFor('Migration', row, { vms }))).toContain('retry-migration');
    expect(ids(remedyFor('Migration', row, { vms }))).not.toContain('cancel-migration');
    expect(deletePlan('migrations', [row]).error).toMatch(/already Failed/);
    expect(deletePlan('migrations', [{ ...row, status: 'Running' }]).run).toBeTypeOf('function');
    expect(remedyFor('Migration', { ...row, status: 'NeedsRecovery' }, { vms }).actions.every((a) => a.id === 'open')).toBe(true);
  });

  it('resumes a paused schedule', () => {
    expect(remedyFor('Schedule', { ns: 'default', name: 'n', vm: 'web', status: 'Paused' }, { vms }).actions[0].id).toBe('resume-schedule');
  });

  it('offers S3 credentials to administrators only', () => {
    const r = remedyFor('Backup', { ns: 'default', name: 'b', vm: 'web', status: 'Failed', reason: "Secret 's3' does not exist in this namespace" }, { vms });
    expect(ids(r)).toContain('s3-credentials');
    expect(splitByRole('write', r.actions).yes.map((a) => a.id)).not.toContain('s3-credentials');
    expect(splitByRole('readonly', r.actions).yes.every((a) => a.id === 'open')).toBe(true);
    expect(splitByRole('admin', r.actions).needs).toBe('');
  });

  it('leaves a missing guest agent to the person, apart from starting a stopped machine', () => {
    expect(guestRemedy({ ns: 'd', name: 'a', running: false, status: 'Halted' }).actions[0].id).toBe('start-vm');
    expect(guestRemedy({ ns: 'd', name: 'a', running: true }).steps[0].command).toContain('qemu-guest-agent');
  });
});

describe('running a remedy', () => {
  const client = () => ({ vmAction: vi.fn(async () => ({})), createSnapshot: vi.fn(async () => ({})), createBackupCredentials: vi.fn(async () => ({})), resolveAlert: vi.fn(async () => ({})) });

  it('does not touch a machine when the power cycle is declined', async () => {
    const c = client();
    const ask = vi.fn(async () => false);
    expect(await runRemedy({ id: 'power-cycle', ns: 'default', vm: 'web', why: 'qmp' }, { client: c, ask })).toBeNull();
    expect(ask.mock.calls[0][0]).toMatchObject({ danger: true, message: POWER_CYCLE_TEXT.qmp });
    expect(POWER_CYCLE_TEXT.qmp).toMatch(/without a clean shutdown/);
    expect(c.vmAction).not.toHaveBeenCalled();
  });

  it('restarts after a yes, and lets a failure reach the caller', async () => {
    const c = client();
    await runRemedy({ id: 'power-cycle', ns: 'default', vm: 'web' }, { client: c, ask: async () => true });
    expect(c.vmAction).toHaveBeenCalledWith('default', 'web', 'restart');
    c.createSnapshot.mockRejectedValue(new Error('nope'));
    await expect(runRemedy({ id: 'take-snapshot', ns: 'default', vm: 'web' }, { client: c })).rejects.toThrow('nope');
  });

  it('resolves the alert by its id', async () => {
    const c = client();
    await runRemedy({ id: 'resolve-alert', alertId: 'abc' }, { client: c });
    expect(c.resolveAlert).toHaveBeenCalledWith('abc');
  });

  it('asks for the secret key in a password field and sends it once', async () => {
    const c = client();
    const form = vi.fn(async () => ({ namespace: 'default', name: 's3', access: ' id ', secret: ' key ' }));
    expect(await addS3Credentials({}, { client: c, form })).toEqual({ namespace: 'default', name: 's3' });
    expect(form.mock.calls[0][0].fields.find((f) => f.name === 'secret').type).toBe('password');
    expect(c.createBackupCredentials).toHaveBeenCalledWith({ namespace: 'default', name: 's3', access_key_id: 'id', secret_access_key: 'key' });
  });

  it('refuses an action it does not know', async () => {
    await expect(runRemedy({ id: 'nope' }, { client: client() })).rejects.toThrow(/Unknown/);
  });
});
