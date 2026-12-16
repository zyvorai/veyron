// Batch live migration: plan (dry run), confirm with the plan hash, watch, abort. The server does the
// work; these helpers only build requests and shape rows. Not verified on hardware: the server logic is
// tested against a fake cluster, because the demo cluster has one node.

export const BATCH_NOTE =
  'Not verified on hardware: batch migration is tested against a fake cluster only (the demo cluster has one node). '
  + 'Run a dry run first; nothing moves until you confirm its plan hash. Abort stops new migrations; running ones finish.';

export const STRATEGY_OPTIONS = [
  { value: 'live', label: 'Live (VM keeps running)' },
  { value: 'auto', label: 'Auto (Kairon chooses)' },
  { value: 'cold', label: 'Cold (stop, start on the target; needed for passthrough devices)' },
];

export const CONCURRENCY_OPTIONS = [1, 2, 3, 4, 5].map((n) => ({ value: String(n), label: `${n} at a time` }));

const LABEL = /^[^=\s,]+=[^=\s,]*$/;
const MACHINE = /^[^/\s,]+\/[^/\s,]+$/;

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);

/** Form for the dry run. Pick Machines by name, by label, or by the node they run on. */
export function planFields() {
  return [
    {
      name: 'machines',
      label: 'Machines, namespace/name, comma-separated (or leave blank and use labels / source node)',
      required: false,
      validate: (v) => (splitList(v).every((m) => MACHINE.test(m)) ? null : 'Write each as namespace/name'),
    },
    {
      name: 'labels',
      label: 'Labels, key=value, comma-separated (all must match)',
      required: false,
      validate: (v) => (splitList(v).every((l) => LABEL.test(l)) ? null : 'Write each as key=value'),
    },
    { name: 'source_node', label: 'Source node (every selected Machine running there)', required: false },
    { name: 'target_node', label: 'Target node (blank: the node with the most free memory)', required: false },
    { name: 'strategy', label: 'Strategy', options: STRATEGY_OPTIONS, defaultValue: 'live' },
    { name: 'concurrency', label: 'Concurrency', options: CONCURRENCY_OPTIONS, defaultValue: '2' },
  ];
}

/** Request body for the plan and for the run (the run adds `plan_hash`). Blank fields are left out. */
export function planBody(form) {
  const body = { strategy: form.strategy || 'live', concurrency: Number(form.concurrency || 2) };
  const machines = splitList(form.machines);
  if (machines.length) body.machines = machines;
  const labels = splitList(form.labels);
  if (labels.length) body.labels = Object.fromEntries(labels.map((l) => l.split('=')));
  for (const k of ['source_node', 'target_node']) {
    const v = String(form[k] || '').trim();
    if (v) body[k] = v;
  }
  return body;
}

/** One line for a plan: how many can move and what stops the rest. */
export function planSummary(plan) {
  if (!plan) return '';
  const s = plan.summary || { total: 0, ok: 0, blocked: 0 };
  return `${s.total} Machines: ${s.ok} can migrate, ${s.blocked} blocked. Strategy ${plan.strategy}, ${plan.concurrency} at a time.`;
}

export const canStart = (plan) => !!plan?.plan_hash && (plan.summary?.ok || 0) > 0;

export const blockerText = (item) => (item.blockers || []).map((b) => b.message).join('; ');

/** What a refused run says. A changed fleet is a 409 PLAN_CHANGED: the caller shows the new plan. */
export const isStale = (e) => e?.status === 409 && /fleet changed|plan_hash/i.test(e?.message || '');

const STATUS = {
  running: 'Running',
  completed: 'Completed',
  completed_with_failures: 'Completed with failures',
  aborted: 'Aborted',
};

/** One table row for a batch. */
export function mapBatch(b) {
  const items = b.items || [];
  const n = (s) => items.filter((i) => i.state === s).length;
  return {
    id: b.id,
    name: b.id,
    status: STATUS[b.status] || b.status,
    machines: String(items.length),
    done: `${n('succeeded')} of ${items.filter((i) => i.state !== 'skipped').length}`,
    failed: String(n('failed')),
    by: b.created_by || '—',
    age: b.created_at ? new Date(b.created_at).toLocaleString() : '—',
    running: b.status === 'running',
    abortRequested: !!b.abort_requested,
    items,
    note: b.note || BATCH_NOTE,
    verified: b.verified || 'mock-only',
  };
}

/** Per-Machine result line, with the way back when one was recorded. */
export function itemLine(i) {
  const way = i.source_node || i.target_node ? ` ${i.source_node || '?'} to ${i.target_node || '?'}` : '';
  return `${i.namespace}/${i.name}${way}: ${String(i.state).replace('_', ' ')}${i.message ? ` (${i.message})` : ''}`;
}
