// Guided restore: choose a source, name the NEW machine, preview (blockers and warnings), confirm with the
// preview hash, follow the run. The server does the work and re-checks the preview at start; these helpers
// only build requests and shape rows. Not verified on hardware: tested against fakes.

export const RESTORE_NOTE =
  'Guided restore always creates a new machine; it never restores over an existing one. '
  + 'Not verified on hardware: it is tested against a fake cluster, not yet a real restore. '
  + 'Starting needs the preview hash and the server checks again first; abort is best effort, because Kairon cannot interrupt a disk copy that is already running.';

export const MACHINE_NAME = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;

/** Sources the wizard can offer: Complete backups and ready disk snapshots. Checkpoints restore in place, so they are left out. */
export function sourceOptions(backups, snapshots) {
  const b = (backups || [])
    .filter((x) => x.status === 'Succeeded')
    .map((x) => ({
      value: `backup|${x.namespace}|${x.name}`,
      label: `Backup ${x.name} of ${x.vm_name} (${x.namespace})`,
    }));
  const s = (snapshots || [])
    .filter((x) => x.kind !== 'vm-state' && (x.ready === true || x.ready_to_use === true || x.status === 'Ready'))
    .map((x) => ({
      value: `snapshot|${x.namespace}|${x.name}`,
      label: `Snapshot ${x.name} of ${x.vm_name || x.vm} (${x.namespace})`,
    }));
  return [...b, ...s];
}

export function wizardFields(options) {
  return [
    { name: 'source', label: 'Restore from', options, required: true },
    {
      name: 'target',
      label: 'Name of the new machine (must not exist)',
      required: true,
      validate: (v) => (MACHINE_NAME.test(String(v).trim()) ? null : 'Lowercase letters, digits and dashes, up to 63 characters'),
    },
    {
      name: 'start',
      label: 'When the restore finishes',
      options: [
        { value: 'no', label: 'Leave the new machine powered off' },
        { value: 'yes', label: 'Power the new machine on' },
      ],
      defaultValue: 'no',
    },
  ];
}

/** Request body for preview and for start (start adds `preview_hash`). */
export function restoreBody(form) {
  const [kind, namespace, name] = String(form.source || '').split('|');
  return {
    source: { kind, namespace, name },
    target: { name: String(form.target || '').trim(), namespace },
    options: { start: form.start === 'yes' },
  };
}

/** A restore the server refused because of blockers or a changed preview: the caller shows a fresh preview. */
export const isRefused = (e) => e?.status === 409 && /blocked|preview changed|changed since/i.test(e?.message || '');

export const canConfirm = (p) => !!p?.preview_hash && p.ok === true && (p.blockers || []).length === 0;

export function previewSummary(p) {
  if (!p) return '';
  const m = p.machine;
  const what = m ? `New machine ${p.target_namespace}/${p.target_name}: ${m.vcpus} vCPU, ${m.memory_mib} MiB.` : `New machine ${p.target_namespace}/${p.target_name}.`;
  const b = (p.blockers || []).length;
  const w = (p.warnings || []).length;
  return `${what} ${b} blocker${b === 1 ? '' : 's'}, ${w} warning${w === 1 ? '' : 's'}.`;
}

const STATUS = { running: 'Running', succeeded: 'Succeeded', failed: 'Failed', aborted: 'Aborted' };

/** One table row for a restore run. */
export function mapRun(r) {
  return {
    id: r.id,
    name: r.id,
    status: STATUS[r.status] || r.status,
    phase: r.phase || '—',
    source: `${r.kind} ${r.source_name}`,
    target: `${r.target_namespace}/${r.target_name}`,
    by: r.requested_by || '—',
    age: r.created_at ? new Date(r.created_at).toLocaleString() : '—',
    running: r.status === 'running',
    abortRequested: !!r.abort_requested,
    phases: r.phases || [],
    message: r.message || '',
    note: r.note || RESTORE_NOTE,
    abortNote: r.abort_note || '',
    verified: r.verified || 'mock-only',
  };
}

/** One line per phase: name, state, when it started and ended. */
export function phaseLine(p) {
  const t = (s) => (s ? new Date(s).toLocaleTimeString() : '');
  const span = p.finished_at ? `${t(p.started_at)} to ${t(p.finished_at)}` : `since ${t(p.started_at)}`;
  return `${p.name}: ${p.state} (${span})${p.message ? `. ${p.message}` : ''}`;
}
