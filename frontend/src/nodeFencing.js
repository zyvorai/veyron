// Manual node fencing: the dry run, the typed confirmation, the attestation. The server does the work and
// enforces every rule; these helpers build requests and word things. Not verified on hardware: the logic is
// tested against a fake cluster, because the demo cluster has one node.

export const FENCE_NOTE =
  'Not verified on hardware: node fencing is tested against a fake cluster only (the demo cluster has one node).';

export const FENCE_WARNING =
  'Fencing is for a node that is dead or cut off, and only once it is powered off. Veyron cannot check power: '
  + 'if the node is still running its machines, restarting them elsewhere starts a second copy of each one '
  + '(split-brain: two machines writing the same disk). Never fence a node you have not switched off.';

export const fenceConfirmText = (node) => `FENCE ${node}`;
export const unfenceConfirmText = (node) => `UNFENCE ${node}`;

/** "7 min", "3 h 5 min", "—" when the node is Ready or the time is unknown. */
export function notReadyLabel(secs) {
  if (secs == null) return '—';
  if (secs < 60) return `${secs} s`;
  const m = Math.floor(secs / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  return h < 48 ? `${h} h ${m % 60} min` : `${Math.round(h / 24)} d`;
}

const REASON = {
  no_other_node: 'No other node',
  pinned: 'Pinned to the node',
  passthrough_device: 'Device claims',
  local_storage: 'Local storage',
  node_selector: 'Node selector',
  architecture: 'CPU architecture',
  taint: 'Taint not tolerated',
  cpu: 'Not enough CPU',
  memory: 'Not enough memory',
  not_running: 'Not running',
  protected: 'Protected, excluded',
  deleting: 'Being deleted',
};

export const reasonLabel = (code) => REASON[code] || code || '';

/** Badge for one machine row of the overview. */
export function machineVerdict(m) {
  if (m.verdict === 'restartable') return { label: 'Can restart elsewhere', tone: 'ok' };
  if (m.local_storage) return { label: 'Local storage: not restartable', tone: 'err' };
  if (m.verdict === 'not_running') return { label: 'Not running', tone: 'info' };
  return { label: reasonLabel(m.reason_code) || 'Blocked', tone: 'err' };
}

/** The dry-run line: what would be restarted, in how many steps, and what stays behind. */
export function planSummary(plan) {
  if (!plan) return '';
  const groups = new Set(plan.items.map((i) => i.group)).size;
  const left = plan.skipped.length;
  const restart = `${plan.items.length} machine${plan.items.length === 1 ? '' : 's'} would restart on other nodes in ${groups} step${groups === 1 ? '' : 's'}`;
  return `${restart}; ${left} stay${left === 1 ? 's' : ''} on the node.`;
}

export const canFence = (plan) => !!plan && !!plan.plan_hash;

/** The form for the fence: the typed confirmation and the attestation, both required. */
export function fenceFields(node) {
  const want = fenceConfirmText(node);
  return [
    {
      name: 'confirm',
      label: `Type ${want} to confirm`,
      placeholder: want,
      validate: (v) => (String(v).trim() === want ? null : `Type exactly: ${want}`),
    },
    {
      name: 'powered_off',
      label: `Is ${node} powered off? Veyron cannot check this`,
      defaultValue: 'no',
      options: [
        { value: 'no', label: 'No, I have not confirmed it is off' },
        { value: 'yes', label: 'Yes, I confirmed the node is powered off' },
      ],
      validate: (v) => (v === 'yes' ? null : 'Switch the node off first, then confirm it here'),
    },
    { name: 'reason', label: 'Reason (ticket, how power was cut)', required: false },
  ];
}

export const fenceBody = (form, plan) => ({
  plan_hash: plan.plan_hash,
  confirm: String(form.confirm).trim(),
  node_is_powered_off: form.powered_off === 'yes',
  exclude_protected: !!plan.exclude_protected,
  ...(String(form.reason || '').trim() ? { reason: String(form.reason).trim() } : {}),
});

export function unfenceFields(node) {
  const want = unfenceConfirmText(node);
  return [
    {
      name: 'confirm',
      label: `Type ${want} to confirm`,
      placeholder: want,
      validate: (v) => (String(v).trim() === want ? null : `Type exactly: ${want}`),
    },
  ];
}

export const unfenceBody = (form) => ({ confirm: String(form.confirm).trim() });

/** The server answers 409 PLAN_CHANGED when the fleet moved since the dry run. */
export const isStale = (e) => e?.status === 409 && /plan changed|plan_hash/i.test(e?.message || '');

const STEP = {
  pending: ['Waiting', 'info'],
  released: ['Released, waiting for placement', 'warn'],
  placed: ['Running elsewhere', 'ok'],
  stuck: ['Not placed yet', 'warn'],
  failed: ['Failed', 'err'],
  cancelled: ['Cancelled', 'info'],
};

export function stepInfo(state) {
  const [label, tone] = STEP[state] || [state, 'info'];
  return { label, tone };
}

const STATUS = {
  fencing: ['Restarting machines', 'warn'],
  fenced: ['Fenced', 'ok'],
  halted: ['Halted: node came back', 'err'],
  unfenced: ['Unfenced', 'info'],
};

export function fenceStatusInfo(status) {
  if (!status) return null;
  const [label, tone] = STATUS[status] || [status, 'info'];
  return { label, tone };
}
