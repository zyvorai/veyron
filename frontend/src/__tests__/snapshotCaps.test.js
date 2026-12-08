import { describe, expect, it } from 'vitest';
import {
  TYPE_CHECKPOINT, TYPE_CHECKPOINT_DISK_ONLY, TYPE_DISK, bannerModel, canRestore, createNotice, defaultRestoreName, isCheckpoint, machineEntry,
  mechanismFor, protectionRows, quiesceHint, quiescedMessage, restorePlan, scheduleNote, snapshotFailure, typeLabel, validMachineName,
} from '../snapshotCaps.js';
import { mapSnapshot } from '../api.js';

const csi = (available, missing = [], reason = '') => ({ available, missing, reason });
const demoHost = {
  kairon: true,
  cluster: {
    csi_snapshots: csi(false, ['VolumeSnapshot CRDs', 'snapshot-controller', 'CSI driver with snapshot support'], 'Disk snapshots are not set up on this cluster.'),
    checkpoints: { available: true },
    storage_classes: [{ name: 'local-path', provisioner: 'rancher.io/local-path', default: true, snapshot_capable: false }],
  },
  machines: [
    { namespace: 'default', name: 'vdemo', mechanism: 'checkpoint', guest_agent: true, csi_snapshots: csi(false, ['VolumeSnapshot CRDs', 'Machine has no PVC-backed volume'], 'No PVC.'), checkpoints: { available: true, reason: 'Checkpoints work.' } },
    { namespace: 'default', name: 'off', mechanism: 'none', guest_agent: false, csi_snapshots: csi(false, [], 'No disk.'), checkpoints: { available: false, reason: 'Machine is Stopped.', missing: ['Running or Paused Machine'] } },
  ],
  fix: { needed: true, snippet: 'kubectl apply -k x', note: 'Veyron never installs anything.' },
};
const ready = {
  kairon: true,
  cluster: { csi_snapshots: csi(true), checkpoints: { available: true } },
  machines: [{ namespace: 'p', name: 'db', mechanism: 'disk', csi_snapshots: csi(true), checkpoints: { available: true } }],
  fix: { needed: false, snippet: '' },
};

describe('mechanism per machine', () => {
  it('uses a checkpoint when disk snapshots are not possible', () => {
    expect(mechanismFor(demoHost, 'default', 'vdemo')).toMatchObject({ mechanism: 'checkpoint', label: TYPE_CHECKPOINT });
  });
  it('uses a disk snapshot when CSI works for the machine', () => {
    expect(mechanismFor(ready, 'p', 'db')).toMatchObject({ mechanism: 'disk', label: TYPE_DISK });
  });
  it('explains instead of disabling when neither works', () => {
    const m = mechanismFor(demoHost, 'default', 'off');
    expect(m.mechanism).toBe('none');
    expect(m.why).toContain('Stopped');
    expect(m.why).toContain('No disk.');
  });
  it('is unknown for machines the API has not listed', () => {
    expect(mechanismFor(demoHost, 'x', 'y').mechanism).toBe('unknown');
    expect(machineEntry(null, 'a', 'b')).toBeNull();
  });
});

describe('banner', () => {
  it('stays away when both mechanisms work', () => {
    expect(bannerModel(ready)).toBeNull();
    expect(bannerModel(ready, { ns: 'p', name: 'db' })).toBeNull();
  });
  it('is informational with a snippet when only disk snapshots are missing', () => {
    const b = bannerModel(demoHost);
    expect(b.tone).toBe('info');
    expect(b.missing).toEqual(['VolumeSnapshot CRDs', 'snapshot-controller', 'CSI driver with snapshot support']);
    expect(b.snippet).toBe('kubectl apply -k x');
    expect(b.fix).toMatch(/checkpoints/i);
  });
  it('adds the machine-specific missing item for one machine', () => {
    expect(bannerModel(demoHost, { ns: 'default', name: 'vdemo' }).missing).toContain('Machine has no PVC-backed volume');
    expect(bannerModel(demoHost).missing).not.toContain('Machine has no PVC-backed volume');
  });
  it('warns and tells a stopped machine to start when nothing works', () => {
    const b = bannerModel(demoHost, { ns: 'default', name: 'off' });
    expect(b.tone).toBe('warn');
    expect(b.fix).toMatch(/Start the machine/);
  });
  it('is silent off the Kairon backend or without data', () => {
    expect(bannerModel({ ...demoHost, kairon: false })).toBeNull();
    expect(bannerModel(null)).toBeNull();
  });
});

describe('notices', () => {
  it('create flow says checkpoints only when disk snapshots are unavailable', () => {
    expect(createNotice(demoHost)).toMatch(/checkpoints \(RAM and disk\) only/);
    expect(createNotice(ready)).toBeNull();
    expect(createNotice({ ...demoHost, kairon: false })).toBeNull();
  });
  it('schedule note says checkpoints cannot be scheduled', () => {
    expect(scheduleNote(demoHost)).toMatch(/cannot run here/);
    expect(scheduleNote(ready)).toMatch(/cannot take checkpoints/);
  });
  it('offers quiesce only for a disk snapshot with the guest agent enabled', () => {
    expect(quiesceHint({ guest_agent: true, mechanism: 'disk' })).toMatch(/Quiesced snapshot/);
    expect(quiesceHint(machineEntry(demoHost, 'default', 'vdemo'))).toBeNull();
    expect(quiesceHint(machineEntry(demoHost, 'default', 'off'))).toBeNull();
    expect(quiesceHint(null)).toBeNull();
  });
  it('does not claim a requested snapshot is quiesced or taken', () => {
    const text = quiescedMessage({ snapshot: { name: 's1' }, consistency: 'pending' });
    expect(text).toMatch(/s1 requested \(pending\)/);
    expect(text).not.toMatch(/taken|\(quiesced\)/);
    expect(text).toMatch(/cannot require the freeze/);
    expect(quiescedMessage({ require_quiesce: true })).toMatch(/told to fail it/);
  });
});

describe('restore plan', () => {
  it('checkpoints restore in place with a danger confirm and a take-one-first hint', () => {
    const p = restorePlan({ name: 'c1', vm: 'vdemo', kind: 'vm-state', age: '2h' });
    expect(p).toMatchObject({ mode: 'in-place', danger: true, confirmLabel: 'Restore in place' });
    expect(p.message).toMatch(/replaced/);
    expect(p.hint).toMatch(/checkpoint of the current state first/);
    expect(p.askName).toBeUndefined();
  });
  it('a checkpoint without memory keeps its label and does not promise memory back', () => {
    const row = mapSnapshot({ name: 'c', kind: 'vm-state', type: TYPE_CHECKPOINT_DISK_ONLY, status: 'Ready' }, 0);
    expect(row.type).toBe(TYPE_CHECKPOINT_DISK_ONLY);
    expect(isCheckpoint(row)).toBe(true);
    const p = restorePlan(row);
    expect(p.mode).toBe('in-place');
    expect(p.message).toMatch(/holds no memory/);
    expect(p.message).not.toMatch(/processes/);
  });
  it('disk snapshots restore into a new machine and ask for its name', () => {
    const p = restorePlan({ name: 's1', vm: 'db', kind: 'disk' });
    expect(p).toMatchObject({ mode: 'new-machine', askName: true, danger: false });
    expect(validMachineName(p.defaultName)).toBe(true);
    expect(p.message).toMatch(/unchanged/);
  });
  it('suggests valid names', () => {
    expect(defaultRestoreName('db', new Date('2026-12-07T10:15:00Z'))).toBe('db-restored-12071015');
    for (const bad of ['', 'Db', '-a', 'a_b', 'a'.repeat(64)]) expect(validMachineName(bad)).toBe(false);
  });
  it('only Ready snapshots can be restored', () => {
    expect(canRestore({ status: 'Ready' })).toBe(true);
    expect(canRestore({ status: 'Failed' })).toBe(false);
    expect(canRestore(null)).toBe(false);
  });
});

describe('failures and rows', () => {
  it('409 and 501 are blocking explanations', () => {
    expect(snapshotFailure({ status: 409, message: 'Start it' })).toMatchObject({ blocking: true, title: 'Snapshot needs a change first' });
    expect(snapshotFailure({ status: 501, message: 'no' })).toMatchObject({ blocking: true, title: 'Snapshot is not available here' });
    expect(snapshotFailure({ status: 500, message: 'boom' })).toMatchObject({ blocking: false });
  });
  it('labels both kinds and sorts newest first', () => {
    expect(typeLabel('vm-state')).toBe(TYPE_CHECKPOINT);
    expect(typeLabel('disk')).toBe(TYPE_DISK);
    expect(isCheckpoint({ kind: 'vm-state' })).toBe(true);
    const rows = protectionRows([
      { name: 'a', kind: 'disk', status: 'Failed', reason: 'no pvc', created: '2026-12-06T00:00:00Z' },
      { name: 'b', kind: 'vm-state', ready: true, size: '3.0 MiB', created: '2026-12-07T00:00:00Z' },
    ]);
    expect(rows.map((r) => r.name)).toEqual(['b', 'a']);
    expect(rows[0]).toMatchObject({ type: TYPE_CHECKPOINT, status: 'Ready', size: '3.0 MiB' });
    expect(rows[1]).toMatchObject({ type: TYPE_DISK, reason: 'no pvc' });
  });
  it('maps type, created and reason from the API', () => {
    expect(mapSnapshot({ name: 's', kind: 'vm-state', created: 'c', status: 'Ready' }, 0)).toMatchObject({ type: TYPE_CHECKPOINT, created: 'c' });
    expect(mapSnapshot({ name: 's', kind: 'disk', status: 'Failed', reason: 'why' }, 0)).toMatchObject({ type: TYPE_DISK, reason: 'why' });
  });
});
