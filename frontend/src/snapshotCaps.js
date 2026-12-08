// Pure helpers for snapshots on the Kairon backend: which mechanism a Machine gets, the banners and
// dialogs that explain what is missing, and the restore flow per snapshot type.
// Facts come from `GET /api/v1/storage/snapshot-capabilities`; nothing here installs anything.

export const TYPE_DISK = 'Disk (CSI)';
export const TYPE_CHECKPOINT = 'Checkpoint (RAM+disk)';
export const TYPE_CHECKPOINT_DISK_ONLY = 'Checkpoint (disk only)';

/** `kind` from the API (`disk` | `vm-state`) to the label shown in tables. */
export const typeLabel = (kind) => (kind === 'vm-state' ? TYPE_CHECKPOINT : kind === 'disk' ? TYPE_DISK : '—');
export const isCheckpoint = (row) => row?.kind === 'vm-state' || row?.type === TYPE_CHECKPOINT || row?.type === TYPE_CHECKPOINT_DISK_ONLY;

/** The capabilities entry of one Machine, or null. */
export function machineEntry(caps, ns, name) {
  return (caps?.machines || []).find((m) => m.namespace === ns && m.name === name) || null;
}

/**
 * What the Snapshot button will do for this Machine. `none` never means "silently disabled":
 * `why` is shown when the button is pressed (or inline) together with the fix.
 */
export function mechanismFor(caps, ns, name) {
  const m = machineEntry(caps, ns, name);
  if (!m) return { mechanism: 'unknown', label: 'Snapshot', why: '' };
  if (m.mechanism === 'disk') return { mechanism: 'disk', label: TYPE_DISK, why: m.csi_snapshots?.reason || '' };
  if (m.mechanism === 'checkpoint') return { mechanism: 'checkpoint', label: TYPE_CHECKPOINT, why: m.checkpoints?.reason || '' };
  return {
    mechanism: 'none',
    label: 'Snapshot unavailable',
    why: [m.checkpoints?.reason, m.csi_snapshots?.reason].filter(Boolean).join(' '),
  };
}

const unique = (list) => [...new Set(list)];

/** Banner for the Snapshots page and the Inspector; `null` when both mechanisms work. */
export function bannerModel(caps, { ns, name } = {}) {
  if (!caps?.cluster || caps.kairon === false) return null;
  const csi = caps.cluster.csi_snapshots || {};
  const entry = ns && name ? machineEntry(caps, ns, name) : null;
  const mech = entry ? mechanismFor(caps, ns, name).mechanism : null;
  const missing = unique([...(csi.missing || []), ...(entry?.csi_snapshots?.missing || [])].filter((x) => x !== 'Machine has no PVC-backed volume' || entry));
  const diskOk = entry ? !!entry.csi_snapshots?.available : !!csi.available;
  const ckptOk = entry ? !!entry.checkpoints?.available : !!caps.cluster.checkpoints?.available;
  if (diskOk && ckptOk) return null;
  const fix = caps.fix || {};
  if (!diskOk && ckptOk) {
    return {
      tone: 'info',
      title: entry ? 'This machine takes checkpoints, not disk snapshots' : 'Disk snapshots are not set up; checkpoints work',
      why: entry?.csi_snapshots?.reason || csi.reason || '',
      fix: 'VM checkpoints (RAM and disk) need nothing extra on a Running or Paused QEMU/FluxVM machine. For disk snapshots, install the add-ons below.',
      missing,
      snippet: fix.snippet || '',
      note: fix.note || '',
      mechanism: mech,
    };
  }
  return {
    tone: 'warn',
    title: 'Snapshots are not possible right now',
    why: [entry?.checkpoints?.reason, entry?.csi_snapshots?.reason || csi.reason].filter(Boolean).join(' '),
    fix: entry?.checkpoints && !entry.checkpoints.available && /Running or Paused/.test((entry.checkpoints.missing || []).join(' '))
      ? 'Start the machine to take a checkpoint, or install the disk snapshot add-ons below.'
      : 'Install the disk snapshot add-ons below.',
    missing,
    snippet: fix.snippet || '',
    note: fix.note || '',
    mechanism: mech,
  };
}

const VERDICT_TITLE = {
  'yes yes': 'Checkpoints and disk snapshots both work',
  'yes no': "Checkpoints work, disk snapshots don't",
  'yes unknown': 'Checkpoints work; disk snapshots are unconfirmed',
  'no yes': "Disk snapshots work, checkpoints don't",
  'no no': 'No snapshot can be taken right now',
  'no unknown': "Checkpoints don't work; disk snapshots are unconfirmed",
};

/** `yes`, `no`, or `unknown`. Unavailable with nothing named as missing means the server could not read it. */
function capState(cap) {
  if (!cap || typeof cap.available !== 'boolean') return 'unknown';
  if (cap.available) return 'yes';
  return cap.missing?.length ? 'no' : 'unknown';
}

const BUTTON = { disk: 'Take disk snapshot', checkpoint: 'Take checkpoint' };

/**
 * The short answer for one Machine's Protection tab, from the capability data only.
 * `failed` means the capability request itself failed.
 */
export function protectionVerdict(caps, ns, name, { failed = false } = {}) {
  const unknown = (title, hint) => ({
    checkpoint: 'unknown', disk: 'unknown', tone: 'info', title, hint, action: 'Take snapshot', reasons: [],
  });
  if (!caps) {
    return failed
      ? unknown('Snapshot support is unknown', 'Veyron could not ask the cluster what works.')
      : unknown('Checking what snapshots work…', '');
  }
  const m = machineEntry(caps, ns, name);
  if (!m) return unknown('Snapshot support is unknown', 'The cluster reported nothing for this machine yet.');
  const checkpoint = capState(m.checkpoints);
  const disk = capState(m.csi_snapshots);
  let title = VERDICT_TITLE[`${checkpoint} ${disk}`];
  if (!title) title = disk === 'yes' ? 'Disk snapshots work; checkpoints are unconfirmed' : 'Snapshot support is unknown';
  const needsStart = (m.checkpoints?.missing || []).includes('Running or Paused Machine');
  let hint = '';
  if (checkpoint === 'no' && disk !== 'yes') {
    hint = needsStart ? 'Start the machine to take a checkpoint.' : 'Details says what is missing.';
  }
  const tone = checkpoint === 'yes' && disk === 'yes' ? 'ok' : checkpoint === 'no' && disk === 'no' ? 'warn' : 'info';
  const reasons = [
    ['Checkpoint', checkpoint, m.checkpoints?.reason || 'Not reported.'],
    ['Disk snapshot', disk, m.csi_snapshots?.reason || 'Not reported.'],
  ];
  return { checkpoint, disk, tone, title, hint, action: BUTTON[m.mechanism] || 'Take snapshot', reasons };
}

/** Small, non-blocking notice on the create-machine flow; `null` when disk snapshots work. */
export function createNotice(caps) {
  if (!caps?.cluster || caps.kairon === false) return null;
  if (caps.cluster.csi_snapshots?.available) return null;
  return 'Disk snapshots are not set up on this cluster, so this machine will support checkpoints (RAM and disk) only.';
}

/** Scheduled snapshots are Kairon-native disk snapshots; say so when they cannot run. */
/** True only when the cluster is known to have no way to run a snapshot schedule. */
export function schedulesBlocked(caps) {
  return !!caps?.cluster && caps.kairon !== false && !caps.cluster.csi_snapshots?.available;
}

export function scheduleNote(caps) {
  if (!caps?.cluster || caps.kairon === false) return null;
  if (!schedulesBlocked(caps)) {
    return 'Schedules take disk (CSI) snapshots of machines with a PVC-backed volume. They cannot take checkpoints; take those by hand.';
  }
  return 'Schedules cannot run here: Kairon schedules take disk (CSI) snapshots only, and disk snapshots are not set up on this cluster. Checkpoints cannot be scheduled; take them by hand from a machine.';
}

/** Quiesce hint: only for a disk snapshot of a machine with the guest agent enabled. */
export function quiesceHint(entry) {
  if (!entry?.guest_agent || entry.mechanism !== 'disk') return null;
  return 'The guest agent is enabled: Quiesced snapshot under VM Ops asks Kairon to freeze guest filesystems for the disk snapshot.';
}

/** What to say after requesting a quiesced snapshot: it is not taken yet, and nothing is claimed about the freeze. */
export function quiescedMessage(r) {
  const name = r?.snapshot?.name || '';
  const rule = r?.require_quiesce
    ? 'Kairon was told to fail it if the guest filesystems cannot be frozen.'
    : 'This cluster cannot require the freeze, so the snapshot may end up crash-consistent.';
  return `Snapshot ${name} requested (${r?.consistency || 'pending'}). ${rule} Its Consistency under Protection says quiesced only if they were frozen.`;
}

/** Name suggested for the new machine when restoring a disk snapshot. */
export function defaultRestoreName(vm, now = new Date()) {
  const p = (n) => String(n).padStart(2, '0');
  const stamp = `${p(now.getUTCMonth() + 1)}${p(now.getUTCDate())}${p(now.getUTCHours())}${p(now.getUTCMinutes())}`;
  return `${String(vm || 'machine').slice(0, 40)}-restored-${stamp}`.replace(/[^a-z0-9-]/g, '-');
}

export const validMachineName = (n) => /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(n || ''));

/** How a restore is confirmed, per snapshot type. */
export function restorePlan(row) {
  if (!row) return null;
  if (isCheckpoint(row)) {
    return {
      mode: 'in-place',
      title: `Restore checkpoint ${row.name}?`,
      message: `${row.vm} stops and starts again from this checkpoint. ${row.type === TYPE_CHECKPOINT_DISK_ONLY ? 'It holds no memory: the disk' : 'Its running state (memory, processes, disk)'} is replaced by what it was at ${row.age && row.age !== '—' ? `${row.age} ago` : 'that time'}. Anything since is lost.`,
      hint: 'Tip: take a checkpoint of the current state first so you can come back.',
      confirmLabel: 'Restore in place',
      danger: true,
    };
  }
  return {
    mode: 'new-machine',
    title: `Restore ${row.name} to a new machine`,
    message: `A disk snapshot never overwrites a disk: it creates new volumes and a new machine from them. ${row.vm} is left unchanged.`,
    hint: '',
    confirmLabel: 'Restore to new machine',
    danger: false,
    askName: true,
    defaultName: defaultRestoreName(row.vm),
  };
}

/** A restore can only be offered once the snapshot is usable. */
export function canRestore(row) {
  return !!row && /^(ready|succeeded)$/i.test(row.status || '');
}

/** Dialog text when creating a snapshot is refused (409/501) or fails. */
export function snapshotFailure(err) {
  const status = err?.status;
  const msg = err?.message || String(err || 'Snapshot failed');
  // Cut off, not refused: it may well be saving, so never call it failed.
  if (status === 408 || status === 504) return { title: 'Not confirmed yet', message: msg, blocking: true };
  if (status === 409 || status === 501) return { title: status === 409 ? 'Snapshot needs a change first' : 'Snapshot is not available here', message: msg, blocking: true };
  return { title: 'Snapshot failed', message: msg, blocking: false };
}

/** Rows for the Protection tab: both kinds, newest first, with the type label. */
export function protectionRows(list) {
  return [...(list || [])]
    .map((s) => ({
      name: s.name,
      type: s.type || typeLabel(s.kind),
      kind: s.kind,
      status: s.status || (s.ready ? 'Ready' : 'Pending'),
      age: s.age || '—',
      size: s.size || '',
      created: s.created || '',
      reason: s.reason || '',
    }))
    .sort((a, b) => String(b.created).localeCompare(String(a.created)));
}
