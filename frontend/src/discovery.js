// Multi-hypervisor discovery: sources, scan, plan, migrate. The server does the work; these helpers
// build requests and shape rows. Fake-tested only: nothing here has run against a real vCenter,
// Proxmox or Hyper-V.

export const DISCOVERY_NOTE =
  'Fake-tested only: discovery has not been run against a real vCenter, Proxmox or Hyper-V. '
  + 'Veyron does not copy disks: it creates Machines from disks you already exported, through the import path. '
  + 'Run a plan first; a real run needs the plan hash and a typed phrase and runs as a job you can abort or resume. '
  + 'Hyper-V is read over WinRM (HTTPS, Basic auth) and has only run against a fake WinRM host.';

export const KIND_OPTIONS = [
  { value: 'vcenter', label: 'VMware vCenter (7.0 U2 or later)' },
  { value: 'proxmox', label: 'Proxmox VE' },
  { value: 'hyperv', label: 'Hyper-V (WinRM over HTTPS, Basic auth; fake-tested)' },
];

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);

/** Form for a new source. Credentials are write-only: they are never shown again. */
export function sourceFields() {
  return [
    { name: 'name', label: 'Name (lowercase letters, digits, dash)', required: true, validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$/.test(v) ? null : 'Use lowercase letters, digits and dashes') },
    { name: 'kind', label: 'Kind', options: KIND_OPTIONS, defaultValue: 'vcenter' },
    { name: 'url', label: 'https URL of the endpoint', required: true, validate: (v) => (/^https:\/\//i.test(v) ? null : 'Must start with https://') },
    { name: 'username', label: 'Username (vCenter, Hyper-V)', required: false },
    { name: 'password', label: 'Password (vCenter, Hyper-V; stored in a Secret)', required: false, secret: true },
    { name: 'token_id', label: 'Proxmox API token id (user@realm!name)', required: false },
    { name: 'token_secret', label: 'Proxmox API token secret', required: false, secret: true },
    { name: 'ca_pem', label: 'CA bundle (PEM) for a private CA, optional', required: false },
    {
      name: 'tls',
      label: 'TLS',
      options: [
        { value: 'verify', label: 'Verify the certificate (recommended)' },
        { value: 'insecure', label: 'INSECURE: do not verify (audited, shown as INSECURE)' },
      ],
      defaultValue: 'verify',
    },
    { name: 'allow_private', label: 'Private address', options: [{ value: 'no', label: 'Refuse private, loopback and link-local' }, { value: 'yes', label: 'Allow (lab network)' }], defaultValue: 'no' },
  ];
}

export function sourceBody(f) {
  const body = { name: f.name, kind: f.kind || 'vcenter', url: f.url };
  for (const k of ['username', 'password', 'token_id', 'token_secret', 'ca_pem']) {
    const v = String(f[k] || '').trim();
    if (v) body[k] = k === 'ca_pem' ? String(f[k]) : v;
  }
  if (f.tls === 'insecure') body.insecure_skip_tls_verify = true;
  if (f.allow_private === 'yes') body.allow_private = true;
  return body;
}

export function planFields(sources) {
  return [
    { name: 'source', label: 'Source', options: sources.map((s) => ({ value: s.name, label: `${s.name} (${s.kind})` })), defaultValue: sources[0]?.name },
    { name: 'target_namespace', label: 'Namespace for the new Machines', defaultValue: 'default' },
    { name: 'name_prefix', label: 'Prefix for machine names, optional', required: false },
    { name: 'select', label: 'VM names to include, comma-separated (blank: every non-template VM)', required: false },
    { name: 'mapping', label: 'Import mapping profile, optional', required: false },
    { name: 'concurrency', label: 'Machines at once (1 to 16)', defaultValue: '4', validate: (v) => (Number(v) >= 1 && Number(v) <= 16 ? null : '1 to 16') },
    { name: 'boot_only', label: 'Multi-disk VMs', options: [{ value: 'no', label: 'Block them' }, { value: 'yes', label: 'Import the boot disk only' }], defaultValue: 'no' },
  ];
}

export function planBody(f) {
  const options = { namespace: f.target_namespace || 'default', concurrency: Number(f.concurrency || 4) };
  if (String(f.name_prefix || '').trim()) options.name_prefix = f.name_prefix.trim();
  const select = splitList(f.select);
  if (select.length) options.select = select;
  if (String(f.mapping || '').trim()) options.mapping = f.mapping.trim();
  if (f.boot_only === 'yes') options.allow_boot_disk_only = true;
  return { source: f.source, options };
}

/** `exports` is JSON: {"<vm>": {"image_url": "...", "sha256": "...", "format": "qcow2"}}. */
export function parseExports(text) {
  const t = String(text || '').trim();
  if (!t) return { value: {} };
  try {
    const v = JSON.parse(t);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return { error: 'Expected an object keyed by VM name' };
    for (const [vm, e] of Object.entries(v)) {
      if (!e?.image_url || !/^[0-9a-f]{64}$/i.test(e?.sha256 || '')) return { error: `${vm}: needs image_url and a 64-character sha256` };
    }
    return { value: v };
  } catch {
    return { error: 'Not valid JSON' };
  }
}

export const confirmPhrase = (source, n) => `migrate ${n} vms from ${source}`;

export const planSummary = (p) => {
  const s = p?.summary || {};
  return `${s.total || 0} VMs: ${s.ready || 0} ready, ${s.blocked || 0} blocked, ${s.with_warnings || 0} with warnings.`;
};

export const canMigrate = (p) => !!p?.plan_hash && (p.summary?.ready || 0) > 0;

export const issueText = (list) => (list || []).map((i) => i.message).join('; ');

export const isStale = (e) => e?.status === 409 && /inventory changed|plan_hash/i.test(e?.message || '');

export function mapSource(s) {
  const test = s.last_test_ok == null ? 'Not tested' : s.last_test_ok ? 'OK' : 'Failed';
  return {
    id: s.name,
    name: s.name,
    kind: s.kind,
    url: s.url,
    tls: s.insecure ? 'INSECURE' : s.tls === 'custom-ca' ? 'Custom CA' : 'Verified',
    status: s.insecure ? 'INSECURE' : test,
    test,
    creds: s.has_credentials ? 'Set (hidden)' : 'None',
    warnings: s.warnings || [],
    implemented: s.implemented !== false,
    verified: 'fake-tested',
    raw: s,
  };
}

/** Counts and a one-line progress text for a migrate job (`GET /discovery/jobs`). */
export function jobProgress(job) {
  const vms = job?.vms || [];
  const n = (st) => vms.filter((v) => v.state === st).length;
  const c = { total: vms.length, done: n('done'), failed: n('failed'), skipped: n('skipped'), running: n('running'), pending: n('pending') };
  const settled = c.done + c.failed + c.skipped;
  return {
    ...c,
    percent: c.total ? Math.round((settled / c.total) * 100) : 0,
    text: `${c.done}/${c.total} done, ${c.failed} failed, ${c.skipped} skipped, ${c.pending + c.running} left`,
  };
}

export const canAbortJob = (job) => job?.state === 'running' && !job?.abort_requested;
export const canResumeJob = (job) => job?.state === 'interrupted' || job?.state === 'aborted';
export const jobActive = (job) => job?.state === 'running';

export const JOB_STATE_TEXT = {
  running: 'Running',
  done: 'Done',
  failed: 'Failed',
  aborted: 'Aborted',
  interrupted: 'Interrupted (the API restarted); resume it to continue',
};

export function mapJob(job) {
  return {
    id: job.id,
    source: job.source,
    state: job.abort_requested && job.state === 'running' ? 'Aborting' : (JOB_STATE_TEXT[job.state] || job.state),
    progress: jobProgress(job),
    actor: job.actor,
    updated: job.updated_at,
    raw: job,
  };
}
