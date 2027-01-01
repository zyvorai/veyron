import { whileSaving } from './inFlight.js';
import { assessmentPath, operationQuery } from './enterprise.js';
import { addPasskey, completeSecondFactor, needsSecondFactor, passkeySignIn, passkeysSupported } from './mfa.js';
import { askForm, notice } from './dialogCore.js';
const TOKEN_STORAGE = 'veyron_auth_token';
const USER_STORAGE = 'veyron_auth_user';
const THEME_STORAGE = 'veyron_console_theme';

export function getToken() {
  try {
    return localStorage.getItem(TOKEN_STORAGE) || '';
  } catch {
    return '';
  }
}

export function setToken(token) {
  try {
    if (token) localStorage.setItem(TOKEN_STORAGE, token);
    else localStorage.removeItem(TOKEN_STORAGE);
  } catch {
    /* ignore */
  }
}

export function getAuthUser() {
  try {
    const raw = localStorage.getItem(USER_STORAGE);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

export function setAuthUser(user) {
  try {
    if (user) localStorage.setItem(USER_STORAGE, JSON.stringify(user));
    else localStorage.removeItem(USER_STORAGE);
  } catch {
    /* ignore */
  }
}

export function clearSession() {
  setToken('');
  setAuthUser(null);
}

/** Fired when the API rejects the session, so the shell can sign out immediately. */
export const UNAUTHORIZED_EVENT = 'veyron:unauthorized';

function onUnauthorized() {
  clearSession();
  window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
}

/** Reads give up after 20s, mutations after 120s; pass `timeout: 0` to disable. */
const READ_TIMEOUT_MS = 20_000;
const WRITE_TIMEOUT_MS = 120_000;
const HEALTH_TIMEOUT_MS = 5_000;
/** A cut-off request says nothing about the work behind it. */
export const TOOK_TOO_LONG = 'The server took too long to answer. The operation may still be running: check before trying again.';

export function getSavedTheme() {
  try {
    return localStorage.getItem(THEME_STORAGE) || '';
  } catch {
    return '';
  }
}

export function setSavedTheme(theme) {
  try {
    if (theme) localStorage.setItem(THEME_STORAGE, theme);
    else localStorage.removeItem(THEME_STORAGE);
  } catch {
    /* ignore */
  }
}

function httpError(message, status) {
  const e = new Error(message);
  e.status = status;
  return e;
}

/** Netra-style sign-in errors: never show raw server or browser text. */
export function loginErrorMessage(e) {
  if (!e) return '';
  if (e.mfaMessage) return e.mfaMessage;
  if (e.status === 401 || e.status === 403) return 'Wrong username or password.';
  if (e.network || e.status >= 500 || e.status === 404) return 'Could not reach Veyron. Check the URL and try again.';
  return /invalid|wrong|unauthori[sz]ed|credential/i.test(e.message || '')
    ? 'Wrong username or password.'
    : 'Could not reach Veyron. Check the URL and try again.';
}

async function request(path, opts = {}) {
  const { skipAuth, rawText, timeout, ...fetchOpts } = opts;
  const token = getToken();
  const headers = Object.assign({}, fetchOpts.headers || {});
  if (token && !skipAuth) headers.Authorization = `Bearer ${token}`;
  if (fetchOpts.body && !headers['Content-Type']) headers['Content-Type'] = 'application/json';

  const method = (fetchOpts.method || 'GET').toUpperCase();
  const limit = timeout ?? (method === 'GET' ? READ_TIMEOUT_MS : WRITE_TIMEOUT_MS);
  const ctrl = new AbortController();
  const timer = limit ? setTimeout(() => ctrl.abort(), limit) : null;
  let resp;
  let text;
  try {
    resp = await fetch(path, { ...fetchOpts, headers, signal: fetchOpts.signal || ctrl.signal });
    text = await resp.text();
  } catch (e) {
    const err = e.name === 'AbortError' ? new Error(`Timed out after ${Math.round(limit / 1000)}s`) : e;
    err.network = true;
    throw err;
  } finally {
    if (timer) clearTimeout(timer);
  }
  if (rawText) {
    if (resp.status === 401 && !skipAuth) onUnauthorized();
    if (!resp.ok) throw httpError(text.slice(0, 200) || `HTTP ${resp.status}`, resp.status);
    return text;
  }
  let body = null;
  if (text) {
    try {
      body = JSON.parse(text);
    } catch {
      if (!resp.ok) throw httpError(text.slice(0, 200) || `HTTP ${resp.status}`, resp.status);
      throw new Error('Invalid JSON from API');
    }
  }
  if (resp.status === 401 && !skipAuth) {
    onUnauthorized();
  }
  if (!resp.ok) {
    const msg =
      (body && (typeof body.error === 'string' ? body.message || body.error : body.error?.message ?? body.message)) ||
      (resp.status === 408 || resp.status === 504 ? TOOK_TOO_LONG : `HTTP ${resp.status}`);
    throw httpError(String(msg), resp.status);
  }
  if (body && typeof body === 'object' && body.success === false) {
    throw new Error(String(body.error?.message ?? body.message ?? 'Request failed'));
  }
  return body;
}

/**
 * Stream a file into the Kairon image store. XHR rather than fetch: fetch has no
 * upload progress, and multi-GB ISOs need it.
 */
function uploadImage(name, file, { format, replace, onProgress } = {}) {
  return new Promise((resolve, reject) => {
    const q = new URLSearchParams();
    if (format) q.set('format', format);
    if (replace) q.set('replace', 'true');
    const xhr = new XMLHttpRequest();
    xhr.open('PUT', `/api/v1/image-store/${encodeURIComponent(name)}?${q}`);
    const token = getToken();
    if (token) xhr.setRequestHeader('Authorization', `Bearer ${token}`);
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    if (onProgress) xhr.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded / e.total);
    xhr.onerror = () => reject(Object.assign(new Error('Upload failed: network error'), { network: true }));
    xhr.onload = () => {
      let body = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        /* non-JSON error page */
      }
      if (xhr.status === 401) onUnauthorized();
      if (xhr.status >= 200 && xhr.status < 300) resolve(unwrap(body));
      else reject(httpError(body?.error?.message || `Upload failed: HTTP ${xhr.status}`, xhr.status));
    };
    xhr.send(file);
  });
}

const digestHex = (d) => String(d || '').replace(/^sha256:/, '');

/** `stored` is the upload store listing: a catalog image backed by an upload has that file's size. */
export function mapMachineImage(raw, i, stored = []) {
  const name = raw.name || `mimg-${i}`;
  const blob = raw.digest ? stored.find((s) => digestHex(s.digest) === digestHex(raw.digest)) : null;
  return {
    id: `catalog/${name}`,
    name,
    ns: '—',
    catalog: true,
    kind: raw.kind || 'disk',
    type: raw.kind === 'iso' ? 'ISO' : `Disk${raw.format ? ` · ${raw.format}` : ''}`,
    size: blob?.size != null ? fmtBytes(blob.size) : raw.defaults?.disk_size || '—',
    os: raw.os || raw.family || '—',
    age: raw.created ? raw.created.slice(0, 10) : '—',
    src: raw.source || '—',
    version: raw.version || '',
    display: raw.display_name || name,
  };
}

export function mapStoredImage(raw, i) {
  const name = raw.name || `upload-${i}`;
  return {
    id: `store/${name}`,
    name,
    ns: '—',
    stored: true,
    cls: raw.format || '—',
    prov: (raw.digest || '').slice(0, 19),
    total: fmtBytes(raw.size),
    used: 0,
    vols: '—',
  };
}

/** A capture job, shown in the Uploads table until it succeeds. */
export function mapCapture(raw, i) {
  const name = raw.image || `capture-${i}`;
  return {
    id: `capture/${name}`,
    name,
    ns: raw.namespace || '—',
    capture: true,
    cls: raw.phase === 'Failed' ? `Failed: ${raw.message || ''}`.trim() : `Capturing (${raw.phase})`,
    prov: `from ${raw.namespace}/${raw.vm}`,
    total: raw.size ? fmtBytes(raw.size) : '—',
    used: 0,
    vols: '—',
  };
}

export function unwrap(j) {
  if (j == null) return j;
  if (typeof j === 'object' && 'success' in j && j.success === true && 'data' in j) return j.data;
  return j;
}

export function asArray(j) {
  const u = unwrap(j);
  if (Array.isArray(u)) return u;
  if (u && Array.isArray(u.items)) return u.items;
  if (u && Array.isArray(u.vms)) return u.vms;
  if (u && Array.isArray(u.nodes)) return u.nodes;
  if (u && Array.isArray(u.pods)) return u.pods;
  if (u && Array.isArray(u.pvcs)) return u.pvcs;
  if (u && Array.isArray(u.snapshots)) return u.snapshots;
  if (u && Array.isArray(u.backups)) return u.backups;
  if (u && Array.isArray(u.templates)) return u.templates;
  if (u && Array.isArray(u.classes)) return u.classes;
  if (u && Array.isArray(u.nads)) return u.nads;
  if (u && Array.isArray(u.images)) return u.images;
  if (u && Array.isArray(u.catalog)) return u.catalog;
  if (u && Array.isArray(u.integrations)) return u.integrations;
  if (u && Array.isArray(u.notifications)) return u.notifications;
  return [];
}

function nsQ(ns) {
  return ns && ns !== 'all' ? `?namespace=${encodeURIComponent(ns)}` : '?namespace=all';
}

/** API sends vCPU as a number or a label like "2 cores". */
export function parseCount(v) {
  const n = parseInt(String(v ?? ''), 10);
  return Number.isFinite(n) ? n : '—';
}

export function parseMemGi(v) {
  if (v == null) return 0;
  if (typeof v === 'number') return v > 64 ? Math.round(v / 1024) : v;
  const s = String(v);
  const m = s.match(/([\d.]+)\s*(Gi|G|Mi|M|Ki|K)?/i);
  if (!m) return Number(s) || 0;
  const n = parseFloat(m[1]);
  const u = (m[2] || 'Gi').toLowerCase();
  // One decimal so a 512Mi VM reads 0.5 GiB instead of rounding up to 1.
  const r1 = (x) => Math.round(x * 10) / 10;
  if (u.startsWith('mi') || u === 'm') return r1(n / 1024);
  if (u.startsWith('ki') || u === 'k') return r1(n / 1024 / 1024);
  return r1(n);
}

function parseDiskGb(v) {
  if (v == null) return '—';
  if (typeof v === 'number') return v;
  const s = String(v).trim();
  const m = s.match(/^([\d.]+)\s*(Gi|G|Ti|T|Mi)?$/i);
  if (!m) return '—';
  const n = parseFloat(m[1]);
  const u = (m[2] || 'G').toLowerCase();
  if (u.startsWith('ti') || u === 't') return Math.round(n * 1024);
  if (u.startsWith('mi')) return Math.round(n / 1024);
  return Math.round(n);
}

/** API placeholders for "no value" ("N/A", "", "<none>") become a dash. */
function present(v) {
  if (v == null) return '—';
  const s = String(v).trim();
  return !s || /^(n\/a|none|<none>|unknown|null)$/i.test(s) ? '—' : v;
}

/** "2026-10-06T04:42:06Z" → "12m ago"; anything unparseable is returned as-is. */
export function relTime(v) {
  if (!v || v === '—') return '—';
  const t = Date.parse(v);
  if (!Number.isFinite(t)) return v;
  const s = Math.max(0, Math.round((Date.now() - t) / 1000));
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  return `${Math.round(s / 86400)}d ago`;
}

// timeUntil formats how long is left before a future timestamp.
export function timeUntil(v) {
  const t = Date.parse(v);
  if (!Number.isFinite(t)) return '—';
  const s = Math.round((t - Date.now()) / 1000);
  if (s <= 0) return 'expired';
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  if (s < 86400) return `${Math.round(s / 3600)}h`;
  return `${Math.round(s / 86400)}d`;
}

function ageOf(obj) {
  return obj?.uptime || obj?.age || obj?.creation_timestamp || obj?.created || '—';
}

function fmtBytes(n) {
  if (n == null || Number.isNaN(n)) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let v = n;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v.toFixed(v >= 10 || i === 0 ? 0 : 1)} ${units[i]}`;
}

export function mapVm(raw, i) {
  const disk = parseDiskGb(raw.disk_gb ?? raw.disk ?? raw.storage);
  const name = raw.name || raw.metadata?.name || `vm-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  const deleting = Boolean(raw.deletion_timestamp || raw.deletionTimestamp || raw.metadata?.deletionTimestamp);
  const status = deleting ? 'Deleting…' : raw.status || raw.phase || raw.printables_status || 'Unknown';
  return {
    id: `${ns}/${name}`,
    deleting,
    name,
    ns,
    managed: raw.veyron_managed !== false,
    status: String(status).replace(/^VMI?Phase/, '') || 'Unknown',
    // No machine has zero CPUs or memory: 0 means the size is not known yet.
    cpu: parseCount(raw.cpu ?? raw.cpus ?? raw.vcpus ?? raw.spec?.cpu) || '—',
    ram: parseMemGi(raw.memory || raw.ram || raw.memory_gi) || '—',
    disk,
    diskSize: typeof disk === 'number' ? `${disk} GiB` : '—',
    diskSrc: present(raw.disk),
    host: present(raw.node || raw.host || raw.node_name),
    // Behind user-mode NAT the backend sends no ip and an `access` note (node and forwarded ports) instead.
    ip: present(raw.ip || raw.ips?.[0] || raw.interfaces?.[0]?.ipAddress || raw.access),
    age: ageOf(raw),
    os: raw.os || raw.guest_os || raw.template || '—',
    cdroms: Array.isArray(raw.cdroms) ? raw.cdroms : [],
    canFork: typeof raw.can_fork === 'boolean' ? raw.can_fork : null,
    forkBlocker: raw.fork_blocker || '',
    message: raw.message || '',
    control: raw.control || null,
    // A restart or cold resize the server is still running, or that failed and left the machine off.
    powerTask: raw.power_operation || null,
    lease: raw.lease_expires_at ? new Date(raw.lease_expires_at).toLocaleString() : '—',
  };
}

/** Usage percentage, or null when the API has no measurement (never a fake 0). */
function pctOrNull(v) {
  if (v == null || v === '') return null;
  const n = Number(v);
  return Number.isFinite(n) ? Math.round(n) : null;
}

export function mapNode(raw, i) {
  const name = raw.name || raw.metadata?.name || `node-${i}`;
  const ready = raw.ready === true || raw.status === 'Ready' || raw.ready === undefined;
  const unschedulable = raw.unschedulable === true || raw.spec?.unschedulable === true;
  return {
    id: name,
    name,
    status: unschedulable ? 'Cordoned' : ready ? 'Ready' : String(raw.status || 'NotReady'),
    cpu: pctOrNull(raw.cpu_percent ?? raw.cpu_usage),
    mem: pctOrNull(raw.memory_percent ?? raw.mem_usage),
    vms: raw.vm_count ?? raw.vms ?? raw.running_vms ?? '—',
    kernel: raw.kernel || raw.kernel_version || '—',
    age: ageOf(raw),
    cores: raw.cpu_capacity || raw.cores || '—',
    memTotal: raw.memory_capacity || raw.mem_total || '—',
    cordoned: unschedulable,
    address: raw.address || null,
  };
}

export function mapPod(raw, i) {
  const name = raw.name || raw.metadata?.name || `pod-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    status: raw.status || raw.phase || 'Unknown',
    ready: raw.ready || raw.ready_str || '—',
    restarts: raw.restarts ?? raw.restart_count ?? 0,
    node: raw.node || raw.node_name || '—',
    age: ageOf(raw),
    image: raw.image || raw.images?.[0] || '—',
  };
}

export function mapPvc(raw, i) {
  const name = raw.name || raw.metadata?.name || `pvc-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    status: raw.status || raw.phase || 'Unknown',
    cls: raw.storage_class || raw.storageClassName || raw.class || '—',
    size: raw.size || raw.capacity || raw.request || '—',
    used: pctOrNull(raw.used_percent ?? raw.used),
    access: raw.access_modes?.[0] || raw.access || '—',
    age: ageOf(raw),
    vol: raw.volume_name || raw.volume || '—',
  };
}

export function mapClass(raw, i) {
  const name = raw.name || raw.metadata?.name || `sc-${i}`;
  return {
    id: name,
    name,
    cls: raw.is_default ? `${name} (default)` : name,
    prov: raw.provisioner || '—',
    total: raw.capacity || raw.total || '—',
    // The classes endpoint reports no usage; fillPools() fills Total and Volumes from the claims.
    used: pctOrNull(raw.used_percent) ?? NOT_REPORTED,
    vols: raw.volume_count ?? raw.vols ?? '—',
  };
}

export const NOT_REPORTED = 'not reported';

const QTY_UNITS = { '': 1, k: 1e3, m: 1e6, g: 1e9, t: 1e12, p: 1e15, ki: 1024, mi: 1024 ** 2, gi: 1024 ** 3, ti: 1024 ** 4, pi: 1024 ** 5 };

/** Bytes in a Kubernetes quantity such as "20Gi" or "500M", or null when it is not one. */
export function quantityBytes(v) {
  const m = String(v ?? '').trim().match(/^(\d+(?:\.\d+)?)\s*([a-z]{0,2})$/i);
  const u = m && QTY_UNITS[m[2].toLowerCase()];
  return u ? parseFloat(m[1]) * u : null;
}

/**
 * Storage-pool rows with Total and Volumes worked out from the claims in each class. Total is the
 * capacity those claims hold (what is provisioned, not what the backing store has free); Used stays
 * "not reported" because the cluster API does not measure it.
 */
export function fillPools(classes, pvcs) {
  return (classes || []).map((c) => {
    const mine = (pvcs || []).filter((p) => p.cls === c.name);
    const sizes = mine.map((p) => quantityBytes(p.size));
    const known = sizes.filter((n) => n != null);
    return {
      ...c,
      total: c.total !== '—' ? c.total : mine.length === 0 ? '0' : known.length ? fmtBytes(known.reduce((a, n) => a + n, 0)) : NOT_REPORTED,
      vols: c.vols !== '—' ? c.vols : mine.length,
    };
  });
}

/**
 * A Kairon machine's root disk is a `spec.image.diskSize` on the Machine, not a PVC, so the claims
 * list never shows it. One read-only row per machine that records a size.
 */
export function rootDiskRows(vms) {
  return (vms || [])
    .filter((v) => v.managed === false && typeof v.disk === 'number' && !v.deleting)
    .map((v) => ({
      id: `${v.id}#root`,
      name: `${v.name} root disk`,
      vm: v.name,
      ns: v.ns,
      size: `${v.disk} GiB`,
      status: v.status,
    }));
}

export function mapSnapshot(raw, i) {
  const name = raw.name || raw.metadata?.name || `snap-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    vm: raw.vm || raw.vm_name || raw.source_vm || raw.virtual_machine || '—',
    size: raw.size || '—',
    age: ageOf(raw),
    status: raw.status || (raw.ready ? 'Ready' : raw.phase || 'Unknown'),
    kind: raw.kind || '',
    type: raw.type || (raw.kind === 'vm-state' ? 'Checkpoint (RAM+disk)' : raw.kind === 'disk' ? 'Disk (CSI)' : '—'),
    created: raw.created || '',
    reason: raw.reason || raw.message || '',
  };
}

export function mapBackup(raw, i) {
  const name = raw.name || raw.id || `backup-${i}`;
  const ns = raw.namespace || 'default';
  const vm = raw.vm_name || raw.vm || '—';
  return {
    id: String(name),
    name,
    ns,
    vm,
    target: raw.target || raw.location || raw.bucket || vm,
    items: raw.items ?? raw.item_count ?? '—',
    size: raw.size || (raw.size_bytes != null ? `${Math.round(raw.size_bytes / 1024 / 1024)} Mi` : '—'),
    storedOn: raw.stored_on || '—',
    consistency: raw.consistency || '—',
    age: relTime(raw.created_at || raw.last_run || '—'),
    // A backup still being copied is not a healthy one, whatever colour "Running" has for machines.
    status: raw.status === 'Running' ? 'In progress' : raw.status || 'Unknown',
    reason: raw.message || '',
    sched: raw.schedule || '—',
    ret: raw.retention || '—',
  };
}

export function mapImage(raw, i) {
  const name = raw.name || raw.metadata?.name || `img-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    type: raw.type || raw.format || raw.kind || '—',
    size: raw.size || raw.capacity || '—',
    os: raw.os || raw.guest_os || '—',
    age: ageOf(raw) || raw.age || '—',
    src: raw.source || raw.url || raw.source_type || '—',
  };
}

export function mapNetwork(raw, i) {
  const name = raw.name || raw.metadata?.name || `net-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    type: raw.type || raw.cni || 'NAD',
    cidr: raw.cidr || raw.config?.cidr || '—',
    vlan: raw.vlan ?? '—',
    attached: raw.attached ?? raw.attachments ?? '—',
    status: raw.status || 'Up',
    gw: raw.gateway || '—',
  };
}

export function mapTemplate(raw, i) {
  const name = raw.name || raw.id || `tpl-${i}`;
  return {
    id: name,
    name,
    os: raw.custom ? `Custom: ${raw.description || 'size preset'}` : raw.os || raw.guest_os || raw.description || '—',
    cpu: raw.cpu ?? raw.cpus ?? '—',
    ram: parseMemGi(raw.memory || raw.ram),
    disk: parseDiskGb(raw.disk || raw.storage),
    loginUser: raw.login_user || '',
    uses: raw.uses ?? '—',
    ci: raw.cloud_init ? 'yes' : raw.cloud_init === false ? 'no' : '—',
    ...(raw.custom ? { custom: true } : {}),
  };
}

export function wsUrl(path) {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${window.location.host}${path}`;
}

const bulkVms = (namespace, names, action) =>
  request('/api/v1/vms/bulk', { method: 'POST', body: JSON.stringify({ namespace, names, action }) });

const mfaPost = (path, body, auth = true) =>
  request(`/api/v1/auth/mfa/${path}`, { method: 'POST', body: JSON.stringify(body ?? {}), skipAuth: !auth });
/** The public steps of a sign-in that needs a second factor (they carry the signed mfa_token, not a session). */
const mfaSteps = {
  verify: (mfa_token, code) => mfaPost('verify', { mfa_token, code }, false),
  enrolBegin: (mfa_token) => mfaPost('enrol/begin', { mfa_token }, false),
  enrolConfirm: (mfa_token, code) => mfaPost('enrol/confirm', { mfa_token, code }, false),
  // Not verified on hardware: only a software fake authenticator has exercised the server side.
  passkey: (mfa_token) => (passkeysSupported()
    ? passkeySignIn((p, b) => mfaPost(p, b, false), navigator.credentials, mfa_token)
    : Promise.reject(new Error('Passkeys are not available in this browser'))),
};

export const api = {
  mfaStatus: () => request('/api/v1/auth/mfa/status'),
  mfaBegin: () => mfaPost('totp/begin'),
  mfaConfirm: (code) => mfaPost('totp/confirm', { code }),
  mfaTurnOff: (code) => mfaPost('disable', { code }),
  mfaRegenerate: (code) => mfaPost('recovery/regenerate', { code }),
  mfaPasskeys: () => request('/api/v1/auth/mfa/webauthn'),
  mfaAddPasskey: (code, name) => addPasskey((p, b) => mfaPost(p, b), navigator.credentials, code, name),
  mfaPolicy: () => request('/api/v1/auth/mfa/admin/policy'),
  mfaSetPolicy: (require_roles, require_attestation) =>
    request('/api/v1/auth/mfa/admin/policy', {
      method: 'PUT',
      body: JSON.stringify(require_attestation === undefined ? { require_roles } : { require_roles, require_attestation }),
    }),
  mfaUsers: () => request('/api/v1/auth/mfa/admin/users'),
  /** Dry run: what a reset would remove. Nothing changes. */
  mfaResetPreview: (user) => mfaPost(`admin/users/${encodeURIComponent(user)}/reset`, { dry_run: true }),
  login: async (username, password) => {
    const body = await request('/api/v1/auth/login', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
      skipAuth: true,
    });
    let data = unwrap(body) || body;
    // A second factor is required: finish the sign-in with the code (or enrolment) first.
    if (needsSecondFactor(data)) data = await completeSecondFactor(data, mfaSteps, { askForm, notice });
    if (!data?.token) throw new Error('Login response missing token');
    setToken(data.token);
    setAuthUser({
      username: username,
      display_name: data.display_name || username,
      role: data.role || 'readonly',
    });
    return data;
  },
  health: () => request('/api/v1/health', { skipAuth: true, timeout: HEALTH_TIMEOUT_MS }).then(unwrap),
  listVms: (ns = 'all') => request(`/api/v1/vms${nsQ(ns)}`).then(asArray),
  listNodes: () => request('/api/v1/nodes').then(asArray),
  listPods: (ns = 'all', { active = false } = {}) => request(`/api/v1/pods${nsQ(ns)}${active ? '&active=true' : ''}`).then(asArray),
  podSummary: () => request('/api/v1/pods/summary?namespace=all').then(unwrap),
  listPvcs: (ns = 'all') => request(`/api/v1/storage/pvcs${nsQ(ns)}`).then(asArray),
  listStorageClasses: () => request('/api/v1/storage/classes').then(asArray),
  listSnapshots: () => request('/api/v1/snapshots?namespace=all').then(asArray),
  listBackups: () => request('/api/v1/backups?namespace=all').then(asArray),
  listLeases: async () => unwrap(await request('/api/v1/machines/leases?namespace=all')) || {},
  setLease: (ns, name, body) =>
    request(`/api/v1/machines/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/lease`, { method: 'PUT', body: JSON.stringify(body) }),
  extendLease: (ns, name, body) =>
    request(`/api/v1/machines/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/lease/extend`, { method: 'POST', body: JSON.stringify(body) }),
  getMachineHealth: async () => unwrap(await request('/api/v1/machines/health?namespace=all')) || {},
  listMachineGroups: async () => unwrap(await request('/api/v1/machine-groups')) || {},
  getMachineGroup: async (name) => unwrap(await request(`/api/v1/machine-groups/${encodeURIComponent(name)}`)),
  createMachineGroup: (body) => request('/api/v1/machine-groups', { method: 'POST', body: JSON.stringify(body) }),
  updateMachineGroup: (name, body) =>
    request(`/api/v1/machine-groups/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  /** What an action would do to each machine in the group. Nothing changes. */
  previewMachineGroup: (name, action) =>
    request(`/api/v1/machine-groups/${encodeURIComponent(name)}/actions/${encodeURIComponent(action)}`, {
      method: 'POST',
      body: JSON.stringify({ dryRun: true }),
    }),
  /** Start and snapshot only; stop, restart and delete go through confirmDestroy(). */
  runMachineGroup: (name, action) => {
    if (['stop', 'restart', 'delete'].includes(action)) throw new Error('This action goes through confirmDestroy()');
    return request(`/api/v1/machine-groups/${encodeURIComponent(name)}/actions/${encodeURIComponent(action)}`, {
      method: 'POST',
      body: JSON.stringify({ dryRun: false }),
    });
  },
  compareMachines: (names, namespace) =>
    request(`/api/v1/machines/compare?names=${encodeURIComponent(names.replace(/\s+/g, ''))}&namespace=${encodeURIComponent(namespace)}`),
  listPowerSchedules: async () => unwrap(await request('/api/v1/power-schedules')) || {},
  createPowerSchedule: async (body) =>
    unwrap(await request('/api/v1/power-schedules', { method: 'POST', body: JSON.stringify(body) })),
  setPowerScheduleEnabled: (ns, id, enabled) =>
    request(`/api/v1/power-schedules/${encodeURIComponent(ns)}/${encodeURIComponent(id)}/enabled`, { method: 'POST', body: JSON.stringify({ enabled }) }),
  listBackupSchedules: async () => unwrap(await request('/api/v1/backup-schedules?namespace=all')) || {},
  createBackupSchedule: async (body) =>
    unwrap(await request('/api/v1/backup-schedules', { method: 'POST', body: JSON.stringify(body) })),
  listNads: (ns = 'all') => request(`/api/v1/network/nads${nsQ(ns)}`).then(asArray),
  listTemplates: () => request('/api/v1/templates').then(asArray),
  vmAction: (ns, name, action) => {
    if (action === 'delete') throw new Error('Delete goes through confirmDestroy()');
    return request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/${encodeURIComponent(action)}`, {
      method: 'POST',
    });
  },
  cloneVm: (ns, name, newName) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/clone`, {
      method: 'POST',
      body: JSON.stringify({ new_name: newName }),
    }),
  forkVm: (ns, name, count) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/fork`, {
      method: 'POST',
      body: JSON.stringify({ count }),
    }),
  listForks: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/forks`),
  createVm: (body) => request('/api/v1/vms', { method: 'POST', body: JSON.stringify(body) }),
  createSnapshot: (ns, vm, snapshotName) =>
    whileSaving(`${ns}/${vm}`, () =>
      request(`/api/v1/snapshots/${encodeURIComponent(ns)}/${encodeURIComponent(vm)}/create`, {
        method: 'POST',
        body: JSON.stringify(snapshotName ? { snapshot_name: snapshotName } : {}),
      })),
  snapshotCapabilities: (namespace = 'all') =>
    request(`/api/v1/storage/snapshot-capabilities?namespace=${encodeURIComponent(namespace)}`).then(unwrap),
  listVmSnapshots: (ns, vm) =>
    request(`/api/v1/snapshots/${encodeURIComponent(ns)}/${encodeURIComponent(vm)}`).then(asArray),
  restoreSnapshot: (ns, name, newName) =>
    whileSaving(`${ns}/snapshot:${name}`, () =>
      request(`/api/v1/snapshots/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/restore`, {
        method: 'POST',
        body: JSON.stringify(newName ? { new_name: newName } : {}),
      })),
  createBackup: ({ vm_name, namespace, name, compress = false, encrypt = false }) =>
    request('/api/v1/backups', {
      method: 'POST',
      body: JSON.stringify({ vm_name, namespace, name, compress, encrypt }),
    }),
  resizePvc: (ns, name, newSize) =>
    request(`/api/v1/storage/pvcs/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, {
      method: 'PATCH',
      body: JSON.stringify({ new_size: newSize }),
    }),
  createPvc: ({ name, namespace = 'default', size, storage_class }) =>
    request('/api/v1/storage/pvcs', {
      method: 'POST',
      body: JSON.stringify({ name, namespace, size, storage_class }),
    }),
  cordonNode: (name) => request(`/api/v1/nodes/${encodeURIComponent(name)}/cordon`, { method: 'POST' }),
  uncordonNode: (name) => request(`/api/v1/nodes/${encodeURIComponent(name)}/uncordon`, { method: 'POST' }),
  importVm: (body) => request('/api/v1/imports', { method: 'POST', body: JSON.stringify(body) }),
  listImports: (namespace = 'all') => request(`/api/v1/imports?namespace=${encodeURIComponent(namespace)}`),
  // Kairon image catalog (MachineImage) and the upload store behind it.
  listMachineImages: () => request('/api/v1/machine-images').then(asArray),
  publishMachineImage: (body) => request('/api/v1/machine-images', { method: 'POST', body: JSON.stringify(body) }),
  listImageStore: () => request('/api/v1/image-store').then(asArray),
  captureVm: (ns, vm, body) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(vm)}/capture`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  ejectCdrom: (ns, vm, cdrom) =>
    request(
      `/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(vm)}/cdroms/${encodeURIComponent(cdrom)}/eject`,
      { method: 'POST' },
    ),
  listImageCaptures: () => request('/api/v1/image-captures').then(asArray),
  uploadImage,
  createNad: (body) => request('/api/v1/network/nads', { method: 'POST', body: JSON.stringify(body) }),
  podLogs: async (name, ns) => {
    const body = await request(
      `/api/v1/pods/${encodeURIComponent(name)}/logs?namespace=${encodeURIComponent(ns || 'default')}`,
    );
    const data = unwrap(body);
    if (typeof data === 'string') return data;
    if (Array.isArray(data)) {
      return data
        .map((e) => {
          const ts = e.timestamp ? `${e.timestamp} ` : '';
          return `${ts}${e.message || e.line || JSON.stringify(e)}`;
        })
        .join('\n');
    }
    if (data?.logs) return typeof data.logs === 'string' ? data.logs : JSON.stringify(data.logs, null, 2);
    return JSON.stringify(data, null, 2);
  },
  wsTicket: async () => {
    const body = await request('/api/v1/ws/ticket', { method: 'POST', body: JSON.stringify({}) });
    const data = unwrap(body) || body;
    if (!data?.ticket) throw new Error('Missing WS ticket');
    return data;
  },
  listNotifications: () => request('/api/v1/notifications?namespace=all').then(asArray),
  integrationsStatus: async () => {
    const body = await request('/api/v1/integrations/status');
    return unwrap(body) || body;
  },
  platformVersions: async () => unwrap(await request('/api/v1/platform/versions')) || {},
  platformCapabilities: async () => unwrap(await request('/api/v1/platform/capabilities')) || {},
  getSelfHealingPolicy: async () => unwrap(await request('/api/v1/self-healing/policy')) || {},
  setSelfHealingPolicy: (policy) =>
    request('/api/v1/self-healing/policy', { method: 'POST', body: JSON.stringify(policy) }),
  vmEvents: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/events`).then(asArray),
  vmMetrics: async (vm, ns) => {
    const q = ns ? `?namespace=${encodeURIComponent(ns)}` : '';
    return unwrap(await request(`/api/v1/metrics/${encodeURIComponent(vm)}${q}`)) || null;
  },
  getExpose: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/expose`).then(unwrap),
  putExpose: (ns, name, body) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/expose`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  getRdpExpose: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/rdp-expose`).then(unwrap),
  putRdpExpose: (ns, name, body) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/rdp-expose`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  getVmResize: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/resize`),
  resizeVm: (ns, name, body) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/resize`, {
      method: 'POST',
      body: JSON.stringify(body),
      timeout: 150_000,
    }),
  listInstanceTypes: (namespace = 'default') =>
    request(`/api/v1/instance-types?namespace=${encodeURIComponent(namespace)}`),
  seedInstanceTypes: (namespace = 'default') =>
    request('/api/v1/instance-types/seed', { method: 'POST', body: JSON.stringify({ namespace }) }),
  createInstanceType: (body) =>
    request('/api/v1/instance-types', { method: 'POST', body: JSON.stringify(body) }),
  hotplugVm: (ns, name, { sockets, memory } = {}) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/hotplug`, {
      method: 'POST',
      body: JSON.stringify({ sockets, memory }),
    }),
  getGuestStatus: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/guest/status`, { timeout: 8000 }).then(unwrap),
  getVmNetwork: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/network`, { timeout: 8000 }).then(unwrap),
  bulkVmAction: (namespace, names, action) => {
    if (action === 'delete') throw new Error('Delete goes through confirmDestroy()');
    return bulkVms(namespace, names, action);
  },

  guestPatch: (ns, name, body = {}) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/guest/patch`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  disksReclaim: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/disks/reclaim`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  enableRdpGuest: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/guest-agent/enable-rdp`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  runSelfHealing: (heal = false) =>
    // Without a namespace the server looks only in its own; the policy this runs beside covers all.
    request(`/api/v1/self-healing/run?namespace=all&heal=${heal ? 'true' : 'false'}`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  markNotificationsRead: (ids) =>
    request('/api/v1/notifications/read', {
      method: 'POST',
      body: JSON.stringify({ notification_ids: ids }),
    }),
  listCatalogTemplates: async () => {
    const body = await request('/api/v1/crds/templates');
    const data = unwrap(body) || body;
    if (Array.isArray(data)) return data;
    if (Array.isArray(data?.items)) return data.items;
    return asArray(body);
  },
  listCatalogProfiles: async () => {
    const body = await request('/api/v1/crds/profiles');
    const data = unwrap(body) || body;
    if (Array.isArray(data)) return data;
    if (Array.isArray(data?.items)) return data.items;
    return asArray(body);
  },
  listGpus: async () => {
    const body = await request('/api/v1/gpus');
    const data = unwrap(body) || body;
    return data;
  },
  listAlerts: () => request('/api/v1/alerts?namespace=all').then(asArray),
  balancerStatus: () => request('/api/v1/balancer/status'),
  balancerSuggestions: () => request('/api/v1/balancer/suggestions'),
  balancerApplyDryRun: (id) =>
    request(`/api/v1/balancer/suggestions/${encodeURIComponent(id)}/apply`, { method: 'POST', body: JSON.stringify({ dry_run: true }) }),
  balancerSettings: (body) => request('/api/v1/balancer/settings', { method: 'POST', body: JSON.stringify(body) }),
  listAutoscalerPolicies: () => request('/api/v1/autoscaler/policies').then(asArray),
  autoscalerStatus: () => request('/api/v1/autoscaler/status'),
  autoscalerHistory: () => request('/api/v1/autoscaler/history?limit=50').then(asArray),
  createAutoscalerPolicy: (body) => request('/api/v1/autoscaler/policies', { method: 'POST', body: JSON.stringify(body) }),
  updateAutoscalerPolicy: (name, body) =>
    request(`/api/v1/autoscaler/policies/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  evaluateAutoscalerPolicy: (name) => request(`/api/v1/autoscaler/policies/${encodeURIComponent(name)}/evaluate`),
  pauseAutoscalerPolicy: (name, paused) =>
    request(`/api/v1/autoscaler/policies/${encodeURIComponent(name)}/pause`, { method: 'POST', body: JSON.stringify({ paused }) }),
  ssoConfig: () => request('/api/v1/auth/sso/config', { skipAuth: true }),
  listSessions: () => request('/api/v1/auth/sessions'),
  planRevokeAllSessions: () => request('/api/v1/auth/sessions/revoke-all', { method: 'POST', body: '{}' }),
  scimTokenStatus: () => request('/api/v1/auth/scim-token'),
  rotateScimToken: () => request('/api/v1/auth/scim-token', { method: 'POST', body: '{}' }),
  identityDirectory: () => request('/api/v1/auth/directory'),
  stateBackupInfo: () => request('/api/v1/state-backup'),
  createStateBackup: (body) => request('/api/v1/state-backup', { method: 'POST', body: JSON.stringify(body), timeout: 60000 }),
  previewStateRestore: (body) => request('/api/v1/state-backup/preview', { method: 'POST', body: JSON.stringify(body), timeout: 60000 }),
  remediationStatus: async () => unwrap(await request('/api/v1/remediation/status', { timeout: 30000 })),
  remediationDryrun: async () => unwrap(await request('/api/v1/remediation/dryrun', { method: 'POST', timeout: 60000 })),
  remediationKill: async (body) => unwrap(await request('/api/v1/remediation/kill', { method: 'POST', body: JSON.stringify(body || {}) })),
  enableRemediationDryRun: async () =>
    unwrap(await request('/api/v1/remediation/enable', { method: 'POST', body: JSON.stringify({ mode: 'dry-run' }) })),
  putRemediationRule: async (name, rule) =>
    unwrap(await request(`/api/v1/remediation/rules/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(rule) })),
  fenceOverview: async () => unwrap(await request('/api/v1/fencing/nodes', { timeout: 30000 })),
  fenceRecord: async (node) => unwrap(await request(`/api/v1/fencing/nodes/${encodeURIComponent(node)}`)),
  planFence: async (node, body) =>
    unwrap(await request(`/api/v1/fencing/nodes/${encodeURIComponent(node)}/plan`, { method: 'POST', body: JSON.stringify(body || {}), timeout: 30000 })),
  listRestoreRuns: () => request('/api/v1/restore/runs').then(asArray),
  preflightCreate: (body, signal) => request('/api/v1/vms/preflight', { method: 'POST', body: JSON.stringify(body), timeout: 15000, signal }),
  previewRestore: (body) => request('/api/v1/restore/preview', { method: 'POST', body: JSON.stringify(body) }),
  listDiscoverySources: () => request('/api/v1/discovery/sources').then((r) => r?.sources || []),
  createDiscoverySource: (body) => request('/api/v1/discovery/sources', { method: 'POST', body: JSON.stringify(body) }),
  testDiscoverySource: (name) =>
    request(`/api/v1/discovery/sources/${encodeURIComponent(name)}/test`, { method: 'POST', body: JSON.stringify({}) }),
  scanDiscovery: (source) => request('/api/v1/discovery/scan', { method: 'POST', body: JSON.stringify({ source }) }),
  planDiscovery: (body) => request('/api/v1/discovery/plan', { method: 'POST', body: JSON.stringify(body) }),
  /** Dry run only: dry_run is forced on, so nothing is created. */
  dryRunDiscoveryMigration: (body) =>
    request('/api/v1/discovery/migrate', { method: 'POST', body: JSON.stringify({ ...body, dry_run: true }) }),
  listDiscoveryJobs: () => request('/api/v1/discovery/jobs').then((r) => r?.jobs || []),
  getDiscoveryJob: (id) => request(`/api/v1/discovery/migrate/${encodeURIComponent(id)}`).then((r) => r?.job || r),
  listBatchMigrations: () => request('/api/v1/migrations/batch').then(asArray),
  planBatchMigration: (body) => request('/api/v1/migrations/batch/plan', { method: 'POST', body: JSON.stringify(body) }),
  listChannels: () => request('/api/v1/notification-channels').then(asArray),
  createChannel: (body) => request('/api/v1/notification-channels', { method: 'POST', body: JSON.stringify(body) }),
  updateChannel: (name, body) =>
    request(`/api/v1/notification-channels/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  /** The daily digest as it would read now (Admin). */
  digestPreview: () => request('/api/v1/notification-channels/digest').then(unwrap),
  /** Send the digest to the channels now (Admin). */
  digestSend: () => request('/api/v1/notification-channels/digest/send', { method: 'POST', body: '{}' }).then(unwrap),
  testChannel: (name) =>
    request(`/api/v1/notification-channels/${encodeURIComponent(name)}/test`, { method: 'POST', body: JSON.stringify({}) }),
  resolveAlert: (id) =>
    request(`/api/v1/alerts/${encodeURIComponent(id)}/resolve`, { method: 'PUT', body: JSON.stringify({}) }),
  listSocDetections: () => request('/api/v1/soc/detections').then(asArray),
  ackSocDetection: (id) =>
    request(`/api/v1/soc/detections/${encodeURIComponent(id)}/ack`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  atlasStatus: async () => unwrap(await request('/api/v1/atlas/status')) || {},
  listAtlasVolumes: () => request('/api/v1/atlas/volumes').then(asArray),
  listAtlasSnapshots: () => request('/api/v1/atlas/snapshots').then(asArray),
  restoreAtlasSnapshot: (id, body = {}) =>
    request(`/api/v1/atlas/snapshots/${encodeURIComponent(id)}/restore`, { method: 'POST', body: JSON.stringify(body) }),
  cloneAtlasSnapshot: (id, body = {}) =>
    request(`/api/v1/atlas/snapshots/${encodeURIComponent(id)}/clone`, { method: 'POST', body: JSON.stringify(body) }),
  listApiKeys: () => request('/api/v1/auth/api-keys').then(asArray),
  accessReview: () => request('/api/v1/auth/access-review'),
  createApiKey: async (body) => unwrap(await request('/api/v1/auth/api-keys', { method: 'POST', body: JSON.stringify(body) })),
  testNotifications: async () => unwrap(await request('/api/v1/notifications/test', { method: 'POST', body: JSON.stringify({}) })),
  createBackupCredentials: (body) =>
    request('/api/v1/backup-schedules/credentials', { method: 'POST', body: JSON.stringify(body) }),
  vmForks: async (ns, name) => unwrap(await request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/forks`)),
  atlasVmCephSnapshot: (ns, name) =>
    request(`/api/v1/atlas/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/ceph-snapshot`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  listMigrations: () => request('/api/v1/migrations').then(asArray),
  listMachineSets: () => request('/api/v1/machinesets').then(asArray),
  scaleMachineSet: (ns, name, replicas) =>
    request(`/api/v1/machinesets/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/scale`, { method: 'POST', body: JSON.stringify({ replicas }) }),
  listDrPlans: async () => unwrap(await request('/api/v1/dr/plans')) || {},
  createDrPlan: (body) => request('/api/v1/dr/plans', { method: 'POST', body: JSON.stringify(body) }),
  updateDrPlan: (name, body) => request(`/api/v1/dr/plans/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  drReadiness: async (name) => unwrap(await request(`/api/v1/dr/plans/${encodeURIComponent(name)}/readiness`, { timeout: 60000 })),
  drRunbook: async (name) => unwrap(await request(`/api/v1/dr/plans/${encodeURIComponent(name)}/runbook`)),
  drRuns: async (name) => unwrap(await request(`/api/v1/dr/plans/${encodeURIComponent(name)}/runs`)),
  /** What a restore test would do. Nothing is created. */
  previewDrTest: async (name) =>
    unwrap(await request(`/api/v1/dr/plans/${encodeURIComponent(name)}/test`, { method: 'POST', body: JSON.stringify({ dryRun: true }), timeout: 60000 })),
  patchStatus: async (ns) => unwrap(await request(`/api/v1/patch-center/status${ns ? `?namespace=${encodeURIComponent(ns)}` : ''}`, { timeout: 30000 })),
  patchCheck: async (ns, name) => unwrap(await request(`/api/v1/patch-center/machines/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/check`, { method: 'POST', body: '{}', timeout: 150000 })),
  patchPlan: async (body) => unwrap(await request('/api/v1/patch-center/plan', { method: 'POST', body: JSON.stringify(body), timeout: 30000 })),
  upgradeCheck: async (query) => unwrap(await request(`/api/v1/upgrade-check?${query}`, { timeout: 60000 })),
  listChangeRequests: async () => unwrap(await request('/api/v1/change-requests')) || {},
  changeActions: async () => unwrap(await request('/api/v1/change-requests/actions')) || {},
  fileChangeRequest: async (body) => unwrap(await request('/api/v1/change-requests', { method: 'POST', body: JSON.stringify(body) })),
  approveChange: (id, comment) =>
    request(`/api/v1/change-requests/${encodeURIComponent(id)}/approve`, { method: 'POST', body: JSON.stringify({ comment }) }),
  rejectChange: (id, comment) =>
    request(`/api/v1/change-requests/${encodeURIComponent(id)}/reject`, { method: 'POST', body: JSON.stringify({ comment }) }),
  cancelChange: (id) => request(`/api/v1/change-requests/${encodeURIComponent(id)}/cancel`, { method: 'POST', body: '{}' }),
  /** The execute step's re-checks. Nothing runs: dryRun defaults to true on the server. */
  checkChange: async (id) =>
    unwrap(await request(`/api/v1/change-requests/${encodeURIComponent(id)}/execute`, { method: 'POST', body: JSON.stringify({ dryRun: true }), timeout: 30000 })),
  listMaintenanceWindows: async () => unwrap(await request('/api/v1/maintenance-windows')) || {},
  createMaintenanceWindow: (body) => request('/api/v1/maintenance-windows', { method: 'POST', body: JSON.stringify(body) }),
  updateMaintenanceWindow: (name, body) =>
    request(`/api/v1/maintenance-windows/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  checkMaintenanceWindow: async ({ namespace, node, label } = {}) => {
    const q = new URLSearchParams();
    if (namespace) q.set('namespace', namespace);
    if (node) q.set('node', node);
    if (label) q.set('label', label);
    return unwrap(await request(`/api/v1/maintenance-windows/check?${q}`));
  },
  slaReport: async (limit = 100) => unwrap(await request(`/api/v1/sla/report?limit=${limit}`, { timeout: 60000 })),
  slaTargets: async () => unwrap(await request('/api/v1/sla/targets')),
  saveSlaTargets: (body) => request('/api/v1/sla/targets', { method: 'PUT', body: JSON.stringify(body) }),
  statusPage: async () => unwrap(await request('/api/v1/status-page')),
  saveStatusPage: async (body) => unwrap(await request('/api/v1/status-page', { method: 'PUT', body: JSON.stringify(body) })),
  /** What the public would see. A draft is previewed without saving; without one the saved page is. */
  previewStatusPage: async (draft) =>
    unwrap(await request('/api/v1/status-page/preview', { method: 'POST', body: JSON.stringify(draft ? { draft } : {}), timeout: 60000 })),
  unpublishStatusPage: async () => unwrap(await request('/api/v1/status-page/unpublish', { method: 'POST', body: JSON.stringify({}) })),
  setStatusOverride: async (id, body) =>
    unwrap(await request(`/api/v1/status-page/components/${encodeURIComponent(id)}/override`, { method: 'PUT', body: JSON.stringify(body) })),
  failoverHeadroom: async (node) => unwrap(await request(`/api/v1/failover/headroom${node ? `?node=${encodeURIComponent(node)}` : ''}`, { timeout: 30000 })),
  /** Read-only what-if: hypothetical additions and/or nodes to drain or cordon. Nothing is changed. */
  capacityWhatIf: async (body) => unwrap(await request('/api/v1/capacity/what-if', { method: 'POST', body: JSON.stringify(body), timeout: 60000 })),
  timelineFrames: async (from, to) => unwrap(await request(`/api/v1/timeline/frames?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`, { timeout: 30000 })),
  timelineAt: async (time) => unwrap(await request(`/api/v1/timeline/at?time=${encodeURIComponent(time)}`, { timeout: 30000 })),
  timelineDiff: async (from, to) => unwrap(await request(`/api/v1/timeline/diff?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`, { timeout: 30000 })),
  timelineMachine: async (ns, name, from, to) => unwrap(await request(`/api/v1/timeline/machines/${encodeURIComponent(ns)}/${encodeURIComponent(name)}?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`, { timeout: 30000 })),
  protectionReport: async () => unwrap(await request('/api/v1/reports/protection?namespace=all', { timeout: 30000 })),
  capacityHeadroom: async () => unwrap(await request('/api/v1/capacity/headroom')) || {},
  topologyMap: async () => unwrap(await request('/api/v1/topology/map')) || {},
  veleroStatus: async () => unwrap(await request('/api/v1/velero/status')) || {},
  createVeleroBackup: (body) =>
    request('/api/v1/velero/backups', { method: 'POST', body: JSON.stringify(body) }),
  createVeleroRestore: (body) =>
    request('/api/v1/velero/restores', { method: 'POST', body: JSON.stringify(body) }),
  gryviaStatus: async () => unwrap(await request('/api/v1/gryvia/status')) || {},
  gryviaNodes: async () => asArray(await request('/api/v1/gryvia/nodes')),
  gryviaTenants: async () => asArray(await request('/api/v1/gryvia/tenants')),
  gryviaUsage: async (groupBy = 'tenant') =>
    unwrap(await request(`/api/v1/gryvia/usage?group_by=${encodeURIComponent(groupBy)}`)) || {},
  netraStatus: async () => unwrap(await request('/api/v1/netra/status')) || {},
  netraFlowSummary: async (ns = 'all') =>
    unwrap(await request(`/api/v1/netra/flows/summary?namespace=${encodeURIComponent(ns)}`)) || {},
  netraVms: async (ns = 'all') =>
    asArray(await request(`/api/v1/netra/vms?namespace=${encodeURIComponent(ns)}`)),
  paqtraStatus: async () => unwrap(await request('/api/v1/paqtra/status')) || {},
  paqtraFlows: async (verdict = '') =>
    unwrap(await request(`/api/v1/paqtra/flows?limit=50${verdict ? `&verdict=${verdict}` : ''}`))?.flows || [],
  paqtraDrops: async () => unwrap(await request('/api/v1/paqtra/drops'))?.drops || [],
  paqtraPosture: async () => unwrap(await request('/api/v1/paqtra/posture')) || {},

  // Operations
  costs: async () => listOf(await request('/api/v1/costs?namespace=all'), 'costs'),
  costSummary: async () => unwrap(await request('/api/v1/costs/summary?namespace=all')) || {},
  listBudgets: async () => listOf(await request('/api/v1/costs/budgets'), 'budgets'),
  createBudget: (body) => request('/api/v1/costs/budgets', { method: 'POST', body: JSON.stringify(body) }),
  chargeback: async (groupBy = 'namespace') =>
    unwrap(await request(`/api/v1/costs/chargeback?group_by=${encodeURIComponent(groupBy)}`)) || {},
  costWaste: async () => unwrap(await request('/api/v1/costs/waste')) || {},
  costRightsizing: async () => unwrap(await request('/api/v1/costs/rightsizing')) || {},
  listRecommendations: async () => listOf(await request('/api/v1/recommendations?namespace=all'), 'recommendations'),
  sloObjectives: async () => listOf(await request('/api/v1/slo/objectives?namespace=all'), 'objectives'),
  sloBurnRate: async () => listOf(await request('/api/v1/slo/burn-rate?namespace=all'), 'burn_rates'),
  recentEvents: async () => listOf(await request('/api/v1/events/recent?namespace=all'), 'events'),
  incidents: async () => unwrap(await request('/api/v1/incidents/timeline?namespace=all')) || {},
  complianceStatus: async () => listOf(await request('/api/v1/compliance/status?namespace=all'), 'frameworks'),
  clusterBlueprint: async (name) => unwrap(await request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}`)),
  updateClusterBlueprint: (name, body) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  /** Read-only: the checks of an apply's dry run; creates nothing. */
  validateBlueprint: (name, body) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/validate`, { method: 'POST', body: JSON.stringify(body) }),
  clusterProfiles: async () => unwrap(await request('/api/v1/cluster-profiles')),
  createClusterProfile: (body) => request('/api/v1/cluster-profiles', { method: 'POST', body: JSON.stringify(body) }),
  updateClusterProfile: (name, body) => request(`/api/v1/cluster-profiles/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  /** Builds an UNSIGNED bundle of cluster blueprints and profiles; the server signs nothing. */
  exportBundle: (body) => request('/api/v1/content-library/export', { method: 'POST', body: JSON.stringify(body) }),
  contentDrafts: async () => unwrap(await request('/api/v1/content-library/drafts')),
  contentKeys: async () => unwrap(await request('/api/v1/content-library/keys')),
  addContentKey: (body) => request('/api/v1/content-library/keys', { method: 'POST', body: JSON.stringify(body) }),
  /** Checks a bundle and stores nothing. */
  verifyBundle: (bundle) => request('/api/v1/content-library/verify', { method: 'POST', body: JSON.stringify({ bundle }) }),
  importBundle: (body) => request('/api/v1/content-library/import', { method: 'POST', body: JSON.stringify(body) }),
  clusterBlueprints: async () => unwrap(await request('/api/v1/cluster-blueprints')),
  /** A dry run unless the body carries dry_run false, the plan hash and the typed name. */
  blueprintApply: (name, body) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/apply`, { method: 'POST', body: JSON.stringify(body) }),
  /** The cluster's custom templates only (built-ins are in `templates`); each row has custom: true. */
  customTemplates: async () => unwrap(await request('/api/v1/custom-templates')),
  /** The app catalog (popular containers) and the fields a custom image takes. */
  appCatalog: async () => unwrap(await request('/api/v1/apps/catalog')),
  /** Apps deployed from the catalog or as custom images. */
  apps: async () => unwrap(await request('/api/v1/apps?namespace=all')),
  deployApp: (body) => request('/api/v1/apps', { method: 'POST', body: JSON.stringify(body) }),
  /** Pull the app's image tag again and restart its pods (Write). */
  updateApp: (ns, name) => request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/update`, { method: 'POST' }),
  /** Last lines of an app pod's log (Write; capped by the API). */
  appLogs: async (ns, name, tail = 200, pod = '') => unwrap(await request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/logs?tail=${tail}${pod ? `&pod=${encodeURIComponent(pod)}` : ''}`)),
  extendApp: (ns, name, hours) => request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/extend`, { method: 'POST', body: JSON.stringify({ hours }) }),
  /** The kubectl equivalent of a workload action; changes nothing. */
  workloadCommand: async (ns, kind, name, verb, replicas) =>
    unwrap(await request(`/api/v1/workloads/${encodeURIComponent(ns)}/${encodeURIComponent(kind)}/${encodeURIComponent(name)}/command?verb=${encodeURIComponent(verb)}${replicas == null ? '' : `&replicas=${encodeURIComponent(replicas)}`}`)),
  /** The kubectl equivalent of an app action (update, remove, extend, keep); changes nothing. */
  appCommand: async (ns, name, verb, query = '') =>
    unwrap(await request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/command?verb=${encodeURIComponent(verb)}${query}`)),
  /** What a stop, scale, restart or delete would affect; changes nothing. */
  blastRadius: async (ns, kind, name, action, { replicas } = {}) =>
    unwrap(await request(`/api/v1/blast-radius/${encodeURIComponent(ns)}/${encodeURIComponent(kind)}/${encodeURIComponent(name)}?action=${encodeURIComponent(action)}${replicas == null ? '' : `&replicas=${encodeURIComponent(replicas)}`}`)),
  /** Why a Pod, Deployment, StatefulSet or DaemonSet is stuck. */
  whyStuck: async (ns, kind, name) =>
    unwrap(await request(`/api/v1/why/${encodeURIComponent(ns)}/${encodeURIComponent(kind)}/${encodeURIComponent(name)}`)),
  /** Rolling restart, scale, stop or start of a Deployment, StatefulSet or DaemonSet (Write). */
  workloadAction: (ns, kind, name, verb, body) =>
    request(`/api/v1/workloads/${encodeURIComponent(ns)}/${encodeURIComponent(kind)}/${encodeURIComponent(name)}/${verb}`, {
      method: 'POST',
      ...(body ? { body: JSON.stringify(body) } : {}),
    }).then(unwrap),
  /** Delete a pod its controller owns, so it is replaced (Write). */
  restartPod: (ns, name) =>
    request(`/api/v1/pods/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/restart`, { method: 'POST' }).then(unwrap),
  /** Kairon container Machines (the /containers routes). */
  listContainers: async () => unwrap(await request('/api/v1/containers?namespace=all')),
  /** Power for a Kairon container Machine: stop, start or restart (Write). */
  containerPower: (ns, name, verb) =>
    request(`/api/v1/containers/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/${verb}`, { method: 'POST' }).then(unwrap),
  createCustomTemplate: (body) => request('/api/v1/custom-templates', { method: 'POST', body: JSON.stringify(body) }),
  /** The recorded applies of a blueprint (last 20), newest first. */
  blueprintApplies: async (name) => unwrap(await request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/applies`)),
  /** Dry run only: lists exactly which machines a rollback of a failed apply would delete. Deletes nothing. */
  blueprintRollbackPlan: (name, id) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/apply/${encodeURIComponent(id)}/rollback`, { method: 'POST', body: JSON.stringify({ dry_run: true }) }),
  gitSources: async () => unwrap(await request('/api/v1/git-template-sources')),
  addGitSource: (body) => request('/api/v1/git-template-sources', { method: 'POST', body: JSON.stringify(body) }),
  syncGitSource: (name, body) => request(`/api/v1/git-template-sources/${encodeURIComponent(name)}/sync`, { method: 'POST', body: JSON.stringify(body), timeout: 120000 }),
  complianceFrameworks: async () => unwrap(await request('/api/v1/compliance/frameworks')),
  complianceFramework: async (id) => unwrap(await request(`/api/v1/compliance/frameworks/${encodeURIComponent(id)}`)),
  /** Reads the cluster, stores the run and returns it. Changes nothing else. */
  runCompliance: (framework) => request('/api/v1/compliance/runs', { method: 'POST', body: JSON.stringify({ framework }), timeout: 120000 }),
  complianceRuns: async (framework) => unwrap(await request(`/api/v1/compliance/runs?framework=${encodeURIComponent(framework)}`)),
  complianceRun: async (id) => unwrap(await request(`/api/v1/compliance/runs/${encodeURIComponent(id)}`)),
  complianceRunCsv: (id) => request(`/api/v1/compliance/runs/${encodeURIComponent(id)}?format=csv`, { rawText: true }),
  complianceWaivers: async () => unwrap(await request('/api/v1/compliance/waivers')),
  createComplianceWaiver: (body) => request('/api/v1/compliance/waivers', { method: 'POST', body: JSON.stringify(body) }),
  complianceReports: async () => listOf(await request('/api/v1/compliance/reports?namespace=all'), 'reports'),
  auditTrail: async () => listOf(await request('/api/v1/audit/trail?namespace=all'), 'entries'),
  auditStats: async () => unwrap(await request('/api/v1/audit/stats?namespace=all')) || {},
  securityFindings: async () => {
    const body = await request('/api/v1/security/findings?namespace=all');
    return { findings: listOf(body, 'findings'), scan: unwrap(body)?.vulnerability_scan };
  },
  securityPosture: async () => unwrap(await request('/api/v1/security/posture?namespace=all')) || {},
  listUsers: async () => listOf(await request('/api/v1/auth/users'), 'users'),
  createUser: (body) => request('/api/v1/auth/users', { method: 'POST', body: JSON.stringify(body) }),
  listTenants: async () => asArray(await request('/api/v1/tenants')),
  createTenant: (body) => request('/api/v1/tenants', { method: 'POST', body: JSON.stringify(body) }),
  listRoles: async () => asArray(await request('/api/v1/roles')),
  listGroups: async () => asArray(await request('/api/v1/groups')),
  createGroup: (body) => request('/api/v1/groups', { method: 'POST', body: JSON.stringify(body) }),
  addGroupMember: (name, user) =>
    request(`/api/v1/groups/${encodeURIComponent(name)}/members`, { method: 'POST', body: JSON.stringify({ user }) }),
  listAutomationRules: async () => asArray(await request('/api/v1/automation/rules')),
  createAutomationRule: (body) => request('/api/v1/automation/rules', { method: 'POST', body: JSON.stringify(body) }),
  listWorkflows: async () => asArray(await request('/api/v1/automation/workflows')),
  createWorkflow: (body) => request('/api/v1/automation/workflows', { method: 'POST', body: JSON.stringify(body) }),
  setUserPassword: (username, password) =>
    request(`/api/v1/auth/users/${encodeURIComponent(username)}/password`, {
      method: 'POST',
      body: JSON.stringify({ password }),
    }),
  rbacRoles: async () => listOf(await request('/api/v1/rbac/roles?namespace=all'), 'roles'),
  rbacBindings: async () => listOf(await request('/api/v1/rbac/bindings?namespace=all'), 'bindings'),
  socHunts: async () => listOf(await request('/api/v1/soc/hunts'), 'hunts'),
  runSocHunt: (body) => request('/api/v1/soc/hunts/run', { method: 'POST', body: JSON.stringify(body) }),
  socPlaybooks: async () => listOf(await request('/api/v1/soc/playbooks'), 'playbooks'),
  triggerSocPlaybook: (id, eventType) =>
    request('/api/v1/soc/playbooks/trigger', {
      method: 'POST',
      body: JSON.stringify({ playbook_id: id, event_type: eventType }),
    }),
  socAttackSurface: async () => unwrap(await request('/api/v1/soc/attack-surface?namespace=all')) || {},
  socExportStatus: async () => listOf(await request('/api/v1/soc/export/status'), 'exporters'),
  socEvents: async () => listOf(await request('/api/v1/soc/events?limit=50'), 'events'),

  // Platform
  listOperators: async () => listOf(await request('/api/v1/operators?namespace=all'), 'operators'),
  listHelmReleases: async () => listOf(await request('/api/v1/helm/releases?namespace=all'), 'releases'),
  listNamespaces: async () => listOf(await request('/api/v1/namespaces'), 'namespaces'),
  listQuotas: async () => listOf(await request('/api/v1/quotas?namespace=all'), 'quotas'),
  createQuota: (ns, body) => request(`/api/v1/quotas/${encodeURIComponent(ns)}`, { method: 'POST', body: JSON.stringify(body) }),
  updateQuota: (ns, name, body) =>
    request(`/api/v1/quotas/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  listLimitRanges: async (ns) => listOf(await request(`/api/v1/limit-ranges?namespace=${encodeURIComponent(ns)}`), 'limit_ranges'),
  createLimitRange: (ns, body) => request(`/api/v1/limit-ranges/${encodeURIComponent(ns)}`, { method: 'POST', body: JSON.stringify(body) }),
  updateLimitRange: (ns, name, body) =>
    request(`/api/v1/limit-ranges/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'PUT', body: JSON.stringify(body) }),
  gitopsStatus: async () => unwrap(await request('/api/v1/gitops/status?namespace=all')) || {},
  gitopsSync: (body = { force: false, dry_run: true }) =>
    request('/api/v1/gitops/sync', { method: 'POST', body: JSON.stringify(body) }).then(unwrap),
  gitopsExport: async (ns, { keepNode } = {}) =>
    request(`/api/v1/gitops/export?namespace=${encodeURIComponent(ns)}${keepNode ? '&keep_node=true' : ''}`),
  /** The Kustomize tree as a tar Blob (binary, so it bypasses the JSON `request`). */
  gitopsExportTar: async (ns, { keepNode } = {}) => {
    const token = getToken();
    const q = `namespace=${encodeURIComponent(ns)}&format=tar${keepNode ? '&keep_node=true' : ''}`;
    const r = await fetch(`/api/v1/gitops/export?${q}`, { headers: token ? { Authorization: `Bearer ${token}` } : {} });
    if (r.status === 401) onUnauthorized();
    if (!r.ok) {
      let msg = `HTTP ${r.status}`;
      try {
        msg = (await r.json()).error || msg;
      } catch {
        /* not JSON */
      }
      throw httpError(String(msg), r.status);
    }
    return r.blob();
  },
  getMachineYaml: async (ns, name) => request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/yaml`),
  putMachineYaml: (ns, name, body) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/yaml`, { method: 'PUT', body: JSON.stringify(body) }),
  catalogStatus: async () => unwrap(await request('/api/v1/catalog/status')) || {},
  catalogSync: () => request('/api/v1/catalog/sync', { method: 'POST' }).then(unwrap),
  listCustomResources: async () =>
    listOf(await request('/api/v1/custom-resources', { timeout: 45_000 }), 'resources'),
  listVeyronCrs: async (kind) => listOf(await request(`/api/v1/crds/${kind}?namespace=all`), 'items'),
  listClusters: async () => unwrap(await request('/api/v1/clusters')) || {},
  fleetClusters: async () => unwrap(await request('/api/v1/fleet/clusters')) || {},
  syncCluster: async (name) => unwrap(await request(`/api/v1/clusters/${encodeURIComponent(name)}/sync`)),
  activateCluster: async (name) =>
    unwrap(await request(`/api/v1/clusters/${encodeURIComponent(name)}/activate`, { method: 'POST' })),
  listWorkloads: async () => listOf(await request('/api/v1/workloads?namespace=all'), 'workloads'),

  // Storage & network
  storageUsage: async () => listOf(await request('/api/v1/storage/usage?namespace=all'), 'usage'),
  storagePools: async () => listOf(await request('/api/v1/storage/pools'), 'pools'),
  storageOrphans: async () => listOf(await request('/api/v1/storage/orphans?namespace=all'), 'orphans'),
  /** Dry run: without `confirm=true` the server only lists what a reclaim would delete. */
  previewOrphanReclaim: async ({ namespace = 'all' } = {}) =>
    unwrap(await request(`/api/v1/storage/orphans?namespace=${encodeURIComponent(namespace)}`, { method: 'DELETE' })) || {},
  listSnapshotSchedules: async () => listOf(await request('/api/v1/snapshot-schedules?namespace=all'), 'schedules'),
  createSnapshotSchedule: (body) =>
    request('/api/v1/snapshot-schedules', { method: 'POST', body: JSON.stringify(body) }),
  snapshotScheduleAction: (ns, name, { method, suffix = '', body }) => {
    if (String(method).toUpperCase() === 'DELETE') throw new Error('Delete goes through confirmDestroy()');
    return request(`/api/v1/snapshot-schedules/${encodeURIComponent(ns)}/${encodeURIComponent(name)}${suffix}`, {
      method,
      ...(body ? { body: JSON.stringify(body) } : {}),
    });
  },
  vmSnapshotPolicy: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/snapshot-policy`)),
  ciliumStatus: async () => unwrap(await request('/api/v1/cilium/status')) || {},
  ciliumPolicies: async () => listOf(await request('/api/v1/cilium/policies?namespace=all'), 'policies'),
  ciliumFlows: async () => unwrap(await request('/api/v1/cilium/flows?namespace=all')) || {},
  networkPolicies: async () => listOf(await request('/api/v1/network-policies?namespace=all'), 'policies'),
  listIngresses: async () => listOf(await request('/api/v1/ingress?namespace=all'), 'ingresses'),

  // Per-VM extras
  // Kairon relay (FluxVM) features — 501 on the KubeVirt backend.
  putGuestFile: async (ns, name, path, bytes, mode) => {
    let bin = '';
    for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return unwrap(
      await request(`${vmPath(ns, name)}/files/put`, {
        method: 'POST',
        body: JSON.stringify({ path, content_base64: btoa(bin), mode }),
      }),
    );
  },
  getGuestFile: async (ns, name, path) =>
    unwrap(await request(`${vmPath(ns, name)}/files/get`, { method: 'POST', body: JSON.stringify({ path }) })),
  /** The machine's captured serial console output, as plain text. */
  vmLogs: async (ns, name, tail = 500) => request(`${vmPath(ns, name)}/logs?tail=${tail}`, { rawText: true }),
  startDiagnostics: async (ns, name, body = {}) =>
    unwrap(await request(`${vmPath(ns, name)}/diagnostics`, { method: 'POST', body: JSON.stringify(body) })),
  getDiagnostics: async (ns, name, token) =>
    unwrap(await request(`${vmPath(ns, name)}/diagnostics/${encodeURIComponent(token)}`)),
  /** Authenticated download of a binary route; saves it through a temporary link. */
  downloadFile: async (path, filename) => {
    const token = getToken();
    const resp = await fetch(path, { headers: token ? { Authorization: `Bearer ${token}` } : {} });
    if (!resp.ok) throw httpError((await resp.text()).slice(0, 200) || `HTTP ${resp.status}`, resp.status);
    const url = URL.createObjectURL(await resp.blob());
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
  },
  quiescedSnapshot: async (ns, name) =>
    unwrap(await request(`${vmPath(ns, name)}/quiesced-snapshot`, { method: 'POST', body: JSON.stringify({}) })),
  vmPressure: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/pressure`)),
  vmNetwork: async (ns, name, kind, limit = 50) =>
    unwrap(await request(`${vmPath(ns, name)}/network/${kind}${limit ? `?limit=${limit}` : ''}`)),
  egressCheck: async (ns, name, host) =>
    unwrap(await request(`${vmPath(ns, name)}/egress-check`, { method: 'POST', body: JSON.stringify({ host }) })),
  getLifecycle: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/lifecycle`)),
  putLifecycle: async (ns, name, body) =>
    unwrap(await request(`${vmPath(ns, name)}/lifecycle`, { method: 'PUT', body: JSON.stringify(body || {}) })),
  getNetworkPolicy: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/network-policy`)),
  putNetworkPolicy: async (ns, name, policy) =>
    unwrap(await request(`${vmPath(ns, name)}/network-policy`, { method: 'PUT', body: JSON.stringify(policy) })),
  getPlacement: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/placement`)),
  putPlacement: async (ns, name, body) =>
    unwrap(await request(`${vmPath(ns, name)}/placement`, { method: 'PUT', body: JSON.stringify(body || {}) })),
  migrationAdvice: async () => unwrap(await request('/api/v1/kairon/advice/migrations')),
  vmScreenshot: async (ns, name, maxWidth = 1280) => {
    const token = getToken();
    const resp = await fetch(`${vmPath(ns, name)}/screenshot?max_width=${maxWidth}`, {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    });
    if (!resp.ok) throw httpError((await resp.text()).slice(0, 200) || `HTTP ${resp.status}`, resp.status);
    return {
      url: URL.createObjectURL(await resp.blob()),
      width: Number(resp.headers.get('x-fluxvm-screen-width')) || 0,
      height: Number(resp.headers.get('x-fluxvm-screen-height')) || 0,
      blank: resp.headers.get('x-fluxvm-screen-blank') === 'true',
    };
  },
  vmInput: async (ns, name, body) =>
    unwrap(await request(`${vmPath(ns, name)}/input`, { method: 'POST', body: JSON.stringify(body) })),
  forkPlan: async (ns, name, body) =>
    unwrap(await request(`${vmPath(ns, name)}/fork/plan`, { method: 'POST', body: JSON.stringify(body || {}) })),
  vmRuntimeEvents: async (ns, name, { event = '', limit = 100 } = {}) =>
    unwrap(await request(`${vmPath(ns, name)}/runtime-events?limit=${limit}${event ? `&event=${encodeURIComponent(event)}` : ''}`)),
  // Network access (per-VM egress policy), Kairon backend.
  maintenancePlan: async (node, allowCold = false) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/maintenance/plan?allow_cold=${allowCold ? 'true' : 'false'}`, { timeout: 30000 })),
  maintenanceStatus: async (node) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/maintenance`)),
  maintenanceStart: async (node, body) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/maintenance`, { method: 'POST', body: JSON.stringify(body || {}) })),
  maintenanceExit: async (node) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/maintenance/exit`, { method: 'POST' })),
  rebalance: async (body) => unwrap(await request('/api/v1/kairon/advice/migrations/apply', { method: 'POST', body: JSON.stringify(body || {}), timeout: 90000 })),
  egressPresets: async (template = '') =>
    unwrap(await request(`/api/v1/egress/presets${template ? `?template=${encodeURIComponent(template)}` : ''}`)),
  egressOverview: async ({ live = false } = {}) => unwrap(await request(`/api/v1/egress/overview?live=${live ? 'true' : 'false'}`, { timeout: live ? 60000 : undefined })),
  egressApply: async (body) => unwrap(await request('/api/v1/egress/apply', { method: 'POST', body: JSON.stringify(body) })),
  vmEgress: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/egress`, { timeout: 30000 })),
  setVmEgress: async (ns, name, body) => unwrap(await request(`${vmPath(ns, name)}/egress`, { method: 'PUT', body: JSON.stringify(body) })),
  vmEgressObserved: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/egress/observed`)),
  vmEgressSuggest: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/egress/suggest`, { method: 'POST', body: '{}' })),
  vmEgressExplain: async (ns, name, { host, port, proto }) =>
    unwrap(await request(`${vmPath(ns, name)}/egress/explain`, { method: 'POST', body: JSON.stringify({ host, port, proto }) })),
  nodeMemory: async (node) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/runtime/memory`)),
  nodeBranches: async (node) => unwrap(await request(`/api/v1/nodes/${encodeURIComponent(node)}/branches`)),
  runtimeCapabilities: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/runtime-capabilities`)),
  guestFilesystem: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/guest-filesystem`, { timeout: 8000 })) || {},
  vmSecurity: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/security`)) || {},
  vmMigrations: async (ns, name) => listOf(await request(`${vmPath(ns, name)}/migrations`), 'migrations'),
  vmVolumes: async (ns, name) => listOf(await request(`${vmPath(ns, name)}/volumes/status`), 'volumes'),
  hotplugVolume: (ns, name, volumeName, pvcName) =>
    request(`${vmPath(ns, name)}/volumes/hotplug`, {
      method: 'POST',
      body: JSON.stringify({ volume_name: volumeName, pvc_name: pvcName }),
    }),

  // Veyron AI
  aiStatus: async () => unwrap(await request('/api/v1/ai/status')) || {},
  aiTools: async () => asArray(await request('/api/v1/ai/tools')),
  aiChat: async (body) =>
    unwrap(await request('/api/v1/ai/chat', { method: 'POST', body: JSON.stringify(body), timeout: 300_000 })),
  listProposals: async (status) =>
    asArray(await request(`/api/v1/ai/proposals${status ? `?status=${encodeURIComponent(status)}` : ''}`)),
  getProposal: async (id) => unwrap(await request(`/api/v1/ai/proposals/${encodeURIComponent(id)}`)),
  approveProposal: async (id, preSnapshot = false) =>
    unwrap(
      await request(`/api/v1/ai/proposals/${encodeURIComponent(id)}/approve`, {
        method: 'POST',
        body: JSON.stringify({ pre_snapshot: preSnapshot }),
      }),
    ),
  rejectProposal: async (id) =>
    unwrap(await request(`/api/v1/ai/proposals/${encodeURIComponent(id)}/reject`, { method: 'POST' })),
  search: async (q, limit = 20) =>
    unwrap(await request(`/api/v1/search?q=${encodeURIComponent(q)}&namespace=all&limit=${limit}`, { timeout: 15_000 })),
  aiSearch: async (query) =>
    unwrap(await request('/api/v1/ai/search', { method: 'POST', body: JSON.stringify({ query }), timeout: 60_000 })),
  aiIntentVm: async (body) =>
    unwrap(await request('/api/v1/ai/intent/vm', { method: 'POST', body: JSON.stringify(body), timeout: 90_000 })),
  aiPolicyDraft: async (description) =>
    unwrap(
      await request('/api/v1/ai/policies/draft', {
        method: 'POST',
        body: JSON.stringify({ description }),
        timeout: 90_000,
      }),
    ),
  aiPolicyPreview: async (policy, submit = false) =>
    unwrap(
      await request('/api/v1/ai/policies/preview', { method: 'POST', body: JSON.stringify({ policy, submit }) }),
    ),
  listInvestigations: async () => asArray(await request('/api/v1/ai/investigations')),
  runInvestigation: async (body) =>
    unwrap(
      await request('/api/v1/ai/investigations/run', { method: 'POST', body: JSON.stringify(body), timeout: 180_000 }),
    ),
  aiForecast: async () => unwrap(await request('/api/v1/ai/forecast')) || {},
  listModels: async () => asArray(await request('/api/v1/ai/models')),
  createModel: async (body) =>
    unwrap(await request('/api/v1/ai/models', { method: 'POST', body: JSON.stringify(body) })),
  getLlmSetting: async () => unwrap(await request('/api/v1/ai/settings/llm')) || {},
  putLlmSetting: async (body) =>
    unwrap(await request('/api/v1/ai/settings/llm', { method: 'PUT', body: JSON.stringify(body) })),
  listMcpServers: async () => asArray(await request('/api/v1/ai/mcp-servers')),
  putMcpServers: async (servers) =>
    unwrap(await request('/api/v1/ai/mcp-servers', { method: 'PUT', body: JSON.stringify({ servers }) })),
  sandboxTemplates: async () => unwrap(await request('/api/v1/sandbox-templates')) || {},
  listSandboxes: async () => unwrap(await request('/api/v1/sandboxes')) || {},
  createSandbox: async (body) =>
    unwrap(await request('/api/v1/sandboxes', { method: 'POST', body: JSON.stringify(body), timeout: 300_000 })),
  sandboxFork: async (id, count = 2) =>
    unwrap(
      await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/fork`, {
        method: 'POST',
        body: JSON.stringify({ count }),
        timeout: 120_000,
      }),
    ),
  sandboxPick: async (id, keep) =>
    unwrap(
      await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/pick`, {
        method: 'POST',
        body: JSON.stringify({ keep }),
      }),
    ),
  sandboxCheckpoints: async (id) =>
    asArray(unwrap(await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/checkpoints`))),
  sandboxUndo: async (id, name) =>
    unwrap(
      await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/undo`, {
        method: 'POST',
        body: JSON.stringify(name ? { name } : {}),
        timeout: 120_000,
      }),
    ),
  sandboxPin: async (id, name) =>
    unwrap(
      await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/pin`, {
        method: 'POST',
        body: JSON.stringify({ name }),
      }),
    ),
  sandboxLedger: async (id) =>
    unwrap(await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/ledger`)) || {},
  sandboxExec: async (id, command, timeoutSecs = 60) =>
    unwrap(
      await request(`/api/v1/sandboxes/${encodeURIComponent(id)}/exec`, {
        method: 'POST',
        body: JSON.stringify({ command, timeout_secs: timeoutSecs }),
        timeout: (timeoutSecs + 30) * 1000,
      }),
    ),
};

/**
 * Stream an agent run over SSE. `onEvent` gets each `{type, ...}` event; resolves when the
 * stream ends. Pass an AbortSignal to stop.
 */
export async function streamAiChat(body, onEvent, signal) {
  const headers = { 'Content-Type': 'application/json', Accept: 'text/event-stream' };
  const token = getToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  const resp = await fetch('/api/v1/ai/chat/stream', {
    method: 'POST',
    headers,
    body: JSON.stringify(body),
    signal,
  });
  if (resp.status === 401) onUnauthorized();
  if (!resp.ok || !resp.body) {
    const text = await resp.text().catch(() => '');
    let msg = `HTTP ${resp.status}`;
    try {
      const j = JSON.parse(text);
      msg = j.error?.message || j.message || msg;
    } catch {
      if (text) msg = text.slice(0, 200);
    }
    throw httpError(msg, resp.status);
  }
  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let buf = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let cut;
    while ((cut = buf.indexOf('\n\n')) >= 0) {
      const chunk = buf.slice(0, cut);
      buf = buf.slice(cut + 2);
      const data = chunk
        .split('\n')
        .filter((l) => l.startsWith('data:'))
        .map((l) => l.slice(5).replace(/^ /, ''))
        .join('\n');
      if (!data) continue;
      try {
        onEvent(JSON.parse(data));
      } catch {
        /* ignore malformed event */
      }
    }
  }
}

/** Role needed to approve a proposal: the highest step role, at least write. */
export function proposalApproverRole(p) {
  const rank = { readonly: 0, write: 1, admin: 2 };
  const top = (p?.steps || []).reduce((m, s) => Math.max(m, rank[s.min_role] ?? 1), 1);
  return top >= 2 ? 'admin' : 'write';
}

export function canApprove(user, p) {
  const rank = { readonly: 0, write: 1, admin: 2 };
  return (rank[user?.role] ?? 0) >= rank[proposalApproverRole(p)];
}

function vmPath(ns, name) {
  return `/api/v1/vms/${encodeURIComponent(ns || 'default')}/${encodeURIComponent(name)}`;
}

/** Unwraps a list endpoint that answers with either a bare array or `{ <key>: [...] }`. */
export function listOf(j, key) {
  const u = unwrap(j);
  if (Array.isArray(u)) return u;
  if (u && Array.isArray(u[key])) return u[key];
  return [];
}

const titleCase = (s) => String(s || '').replace(/[_-]+/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase());

export function money(v, currency = 'USD') {
  const raw = Number(v);
  if (!Number.isFinite(raw)) return '—';
  // -0 and tiny negatives (-0.001) would print as "-$0.00"
  const n = Math.abs(raw) < 0.005 ? 0 : raw;
  return n.toLocaleString(undefined, {
    style: 'currency',
    currency,
    currencyDisplay: 'narrowSymbol',
    maximumFractionDigits: n >= 100 ? 0 : 2,
  });
}

export function mapRecommendation(raw, i) {
  return {
    id: raw.id || `rec-${i}`,
    name: raw.title || raw.id || `Recommendation ${i + 1}`,
    status: raw.priority || 'Medium',
    category: titleCase(raw.category).replace(/\s+/g, ' ') || '—',
    resource: raw.resource || '—',
    effort: raw.effort || '—',
    impact: raw.impact || '—',
    description: raw.description || '—',
  };
}

/** The best time on a raw event: timestamp, then Kubernetes' lastTimestamp, eventTime, firstTimestamp. */
export function eventTimestamp(raw) {
  for (const k of ['timestamp', 'lastTimestamp', 'last_timestamp', 'eventTime', 'event_time', 'firstTimestamp', 'first_timestamp']) {
    const v = raw?.[k];
    if (v && Number.isFinite(Date.parse(v))) return v;
  }
  return '';
}

/** "2026-01-02 03:04:05 UTC" for hover text; empty when v is not a time. */
export function absTime(v) {
  const t = Date.parse(v || '');
  return Number.isFinite(t) ? `${new Date(t).toISOString().slice(0, 19).replace('T', ' ')} UTC` : '';
}

/** Newest first; rows without a time go last. */
export function newestFirst(rows) {
  const ms = (r) => {
    const t = Date.parse(r.at);
    return Number.isFinite(t) ? t : -Infinity;
  };
  return [...rows].sort((a, b) => ms(b) - ms(a));
}

export function mapClusterEvent(raw, i) {
  const ts = eventTimestamp(raw);
  return {
    id: `${ts}-${raw.involved_object || ''}-${i}`,
    name: raw.involved_object || raw.reason || `event-${i}`,
    status: raw.type || 'Normal',
    reason: raw.reason || '—',
    ns: raw.namespace || '—',
    message: tidyEventMessage(raw.message) || '—',
    age: ts ? relTime(ts) : '—',
    at: ts || '—',
  };
}

export function mapIncident(raw, i) {
  return {
    id: raw.id ? `${raw.id}-${i}` : `inc-${i}`,
    name: raw.title || raw.id || `Incident ${i + 1}`,
    status: raw.resolved ? 'Resolved' : raw.severity || 'warning',
    kind: titleCase(raw.kind) || '—',
    vm: raw.vm_name || '—',
    ns: raw.namespace || '—',
    description: raw.description || '—',
    age: relTime(raw.timestamp),
    at: raw.timestamp || '—',
  };
}

export function mapAudit(raw, i) {
  return {
    id: raw.id || `audit-${i}`,
    // The action has its own column; repeating it here reads as if it were the resource's name.
    name: raw.resource_name || '—',
    status: raw.outcome || '—',
    user: raw.user || '—',
    action: raw.action || '—',
    type: raw.resource_type || '—',
    ns: raw.namespace || '—',
    details: tidyEventMessage(raw.details) || '—',
    age: relTime(raw.timestamp),
    at: raw.timestamp || '—',
  };
}

export function mapFinding(raw, i) {
  return {
    id: raw.id || `finding-${i}`,
    name: raw.title || raw.id || `Finding ${i + 1}`,
    status: raw.severity || 'Medium',
    category: raw.category || '—',
    resource: raw.resource || '—',
    description: raw.description || '—',
    recommendation: raw.recommendation || '—',
  };
}

export function mapUser(raw) {
  return {
    id: raw.username,
    name: raw.username,
    status: 'Active',
    role: raw.role || 'readonly',
    display: raw.display_name || '—',
    age: relTime(raw.created_at),
    created: raw.created_at || '—',
  };
}

export function mapRole(raw, i) {
  const rules = Array.isArray(raw.rules) ? raw.rules : [];
  const verbs = [...new Set(rules.flatMap((r) => r.verbs || []))];
  return {
    id: `${raw.namespace || 'cluster'}/${raw.name || i}`,
    name: raw.name || `role-${i}`,
    status: raw.namespace ? 'Namespaced' : 'Cluster',
    ns: raw.namespace || 'cluster-wide',
    rules: rules.length,
    verbs: verbs.includes('*') ? 'all (*)' : verbs.slice(0, 6).join(', ') || '—',
    groups: [...new Set(rules.flatMap((r) => r.api_groups || []))].map((g) => g || 'core').slice(0, 6).join(', ') || '—',
  };
}

export function mapBinding(raw, i) {
  const subjects = Array.isArray(raw.subjects) ? raw.subjects : [];
  return {
    id: `${raw.namespace || 'cluster'}/${raw.name || i}`,
    name: raw.name || `binding-${i}`,
    role: raw.role_name || '—',
    ns: raw.namespace || 'cluster-wide',
    subjects: subjects.map((s) => `${s.kind}:${s.namespace ? `${s.namespace}/` : ''}${s.name}`).join(', ') || '—',
  };
}

export function mapOperator(raw, i) {
  const managed = Array.isArray(raw.managed_resources) ? raw.managed_resources : [];
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `operator-${i}`,
    status: raw.status || 'Unknown',
    ns: raw.namespace || '—',
    version: present(raw.version),
    managed: managed.length,
    managedList: managed.join(', ') || '—',
  };
}

export function mapHelmRelease(raw, i) {
  const chart = [raw.chart, raw.chart_version].filter(Boolean).join('-');
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `release-${i}`,
    status: raw.status || 'unknown',
    ns: raw.namespace || '—',
    chart: chart || '—',
    app: present(raw.app_version),
    revision: raw.revision ?? '—',
    age: relTime(raw.updated_at),
  };
}

// One VM count per namespace: the ResourceQuota's effective `used` count (the same figure the
// Quota tab draws its bar from) wins over the separately listed `vm_count`.
const VM_COUNT_KEYS = [
  'count/machines.kairon.zyvor.dev',
  'count/virtualmachines.kubevirt.io',
  'count/vms.kubevirt.io',
  'count/virtualmachineinstances.kubevirt.io',
];
export function quotaVmCount(raw) {
  const used = raw.used || {};
  const k = VM_COUNT_KEYS.find((key) => used[key] != null);
  const n = k ? Number.parseInt(used[k], 10) : NaN;
  return Number.isNaN(n) ? raw.vm_count ?? 0 : Math.max(n, raw.vm_count ?? 0);
}

export function mapQuota(raw, i) {
  const pair = (used, limit) => (limit ? `${used || '0'} / ${limit}` : '—');
  return {
    id: `${raw.source || 'ResourceQuota'}/${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `quota-${i}`,
    ns: raw.namespace || '—',
    source: raw.source || 'ResourceQuota',
    enforcement: raw.enforcement || '—',
    cpu: pair(raw.cpu_used, raw.cpu_limit),
    memory: pair(raw.memory_used, raw.memory_limit),
    vms: raw.vm_limit != null ? `${quotaVmCount(raw)} / ${raw.vm_limit}` : '—',
    hard: raw.hard || {},
    used: raw.used || {},
    tenant: !!raw.tenant_managed,
    usageSource: raw.usage_source || '',
  };
}

export function mapCustomResource(raw, i) {
  return {
    id: raw.name || `crd-${i}`,
    name: raw.kind || raw.name || `crd-${i}`,
    crd: raw.name || '—',
    group: raw.group || '—',
    version: raw.version || '—',
    scope: raw.scope || '—',
    count: raw.instance_count ?? 0,
  };
}

export function mapContainer(raw, i) {
  const ns = raw.namespace || 'default';
  const name = raw.name || `container-${i}`;
  const phase = raw.phase || 'Unknown';
  const exited = raw.exited === true;
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    status: exited ? (raw.exit_code === 0 ? 'Exited' : 'Failed') : phase,
    image: raw.image || '—',
    node: raw.node || '—',
    restarts: raw.restarts ?? 0,
    exit: raw.exit_code ?? null,
    note: raw.init_error || raw.message || '',
  };
}

export function mapWorkload(raw, i) {
  return {
    id: `${raw.namespace || ''}/${raw.workload_type || ''}/${raw.name || i}`,
    name: raw.name || `workload-${i}`,
    status: raw.status || 'Unknown',
    type: raw.workload_type || '—',
    ns: raw.namespace || '—',
    ready: raw.replicas != null ? `${raw.ready_replicas ?? 0}/${raw.replicas}` : '—',
    replicas: raw.replicas ?? null,
    undo: raw.undo || '',
    cpu: present(raw.cpu_request),
    memory: present(raw.memory_request),
  };
}

export function mapOrphan(raw, i) {
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `pvc-${i}`,
    status: 'Unattached',
    ns: raw.namespace || 'default',
    sc: raw.storage_class || '—',
    size: raw.capacity || '—',
  };
}

export function mapSchedule(raw, i) {
  const legacy = raw.legacy === true;
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `schedule-${i}`,
    status: legacy ? 'Legacy' : raw.enabled === false ? 'Paused' : 'Enabled',
    ns: raw.namespace || 'default',
    vm: raw.vm_name || (raw.selector ? Object.entries(raw.selector).map(([k, v]) => `${k}=${v}`).join(', ') : '—'),
    cron: raw.cron || '—',
    prefix: raw.snapshot_prefix || '—',
    keep: [raw.max_snapshots ? `last ${raw.max_snapshots}` : '', raw.retention_days ? `${raw.retention_days}d` : ''].filter(Boolean).join(' / ') || 'all',
    lastRun: raw.last_run ? relTime(raw.last_run) : legacy ? '—' : raw.last_status || '—',
    lastStatus: raw.last_error || raw.last_status || '—',
    nextRun: raw.next_run ? relTime(raw.next_run) : '—',
  };
}

const selectorText = (sel) =>
  sel && typeof sel === 'object' && Object.keys(sel).length
    ? Object.entries(sel).map(([k, v]) => `${k}=${v}`).join(', ')
    : 'all pods';

export function mapCiliumPolicy(raw, i) {
  return {
    id: `${raw.namespace || 'cluster'}/${raw.name || i}`,
    name: raw.name || `policy-${i}`,
    status: raw.enforcement || 'Enabled',
    kind: raw.policy_kind || 'CNP',
    ns: raw.namespace || 'cluster-wide',
    selector: selectorText(raw.endpoint_selector),
    ingress: raw.ingress_rules ?? 0,
    egress: raw.egress_rules ?? 0,
  };
}

export function mapNetworkPolicy(raw, i) {
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `netpol-${i}`,
    ns: raw.namespace || '—',
    types: (raw.policy_types || []).join(', ') || '—',
    selector: selectorText(raw.pod_selector),
    ingress: raw.ingress_rules ?? 0,
    egress: raw.egress_rules ?? 0,
    age: relTime(raw.created_at),
  };
}

export function mapIngress(raw, i) {
  const rules = Array.isArray(raw.rules) ? raw.rules : [];
  return {
    id: `${raw.namespace || ''}/${raw.name || i}`,
    name: raw.name || `ingress-${i}`,
    ns: raw.namespace || '—',
    cls: raw.class_name || '—',
    hosts: (raw.hosts || []).join(', ') || '—',
    tls: raw.tls ? 'Yes' : 'No',
    backends: rules.map((r) => `${r.path || '/'} → ${r.service_name}:${r.service_port}`).join(', ') || '—',
    age: relTime(raw.created_at),
  };
}

export function mapGpu(raw, i) {
  const node = raw.node || raw.name || `gpu-${i}`;
  const resources = raw.resources || [];
  const first = resources[0] || {};
  const alloc = resources.reduce((a, r) => a + (Number(r.allocatable) || 0), 0);
  return {
    id: node,
    name: node,
    status: raw.vm_usable === false ? 'Containers' : alloc > 0 ? 'Ready' : 'Empty',
    workload: raw.workload_config || '—',
    product: raw.labels?.product || first.resource_name || '—',
    memory: raw.labels?.memory || '—',
    count: alloc || raw.labels?.count || 0,
    kind: first.kind || first.classification || '—',
    resources: resources.map((r) => r.resource_name || r.name).filter(Boolean).join(', ') || '—',
  };
}

/** Kubelet event text names pods as `name_namespace(uid)`; show `namespace/name` instead. */
export function tidyEventMessage(m) {
  if (!m) return m;
  return String(m).replace(/\b([a-z0-9][a-z0-9.-]*)_([a-z0-9][a-z0-9-]*)\([0-9a-f-]{36}\)/g, '$2/$1');
}

export function mapAlert(raw, i) {
  const id = raw.id || `alert-${i}`;
  return {
    id,
    name: raw.name || raw.reason || id,
    status: raw.status || 'firing',
    severity: raw.severity || 'warning',
    message: tidyEventMessage(raw.message) || '—',
    source: raw.source || '—',
    age: relTime(raw.fired_at || raw.age),
    firedAt: raw.fired_at || '—',
    alert: true,
    objectKind: raw.object_kind || '',
    objectName: raw.object_name || '',
    ns: raw.namespace || '',
    about: raw.object_name ? `${raw.object_kind} ${raw.namespace ? `${raw.namespace}/` : ''}${raw.object_name}` : '—',
    needsPowerCycle: !!raw.needs_power_cycle,
  };
}

export function mapSoc(raw, i) {
  const id = raw.id || raw.detection_id || `soc-${i}`;
  return {
    id,
    name: raw.title || raw.name || raw.rule || id,
    status: raw.status || (raw.acked ? 'Acked' : 'Open'),
    severity: raw.severity || raw.level || '—',
    message: raw.message || raw.summary || '—',
    source: raw.source || raw.rule_id || '—',
    age: raw.created_at || raw.timestamp || raw.age || '—',
  };
}

export function mapAtlasVol(raw, i) {
  const id = raw.id || raw.volume_id || `vol-${i}`;
  return {
    id,
    name: raw.name || raw.pvc_name || id,
    status: raw.status || raw.state || '—',
    ns: raw.kubernetes_namespace || raw.namespace || '—',
    size: raw.size || (raw.size_bytes != null ? fmtBytes(raw.size_bytes) : raw.capacity || '—'),
    backend: raw.pool_id || raw.backend || raw.cluster_id || '—',
    pvc: raw.pvc_name || raw.pvc || '—',
  };
}

export function mapAtlasSnap(raw, i) {
  const id = raw.id || raw.snapshot_id || `asnap-${i}`;
  return {
    id,
    name: raw.name || id,
    status: raw.state || raw.status || '—',
    volume: raw.volume_id || raw.volume || '—',
    size: raw.size || (raw.size_bytes != null ? fmtBytes(raw.size_bytes) : '—'),
    age: raw.created_at || raw.age || '—',
  };
}

/** A Kairon MachineSet row: desired, ready and updated replicas, and whether it has caught up. */
export function mapMachineSet(raw, i) {
  const ns = raw.namespace || 'default';
  const name = raw.name || `set-${i}`;
  const want = Number(raw.replicas) || 0;
  const ready = Number(raw.ready) || 0;
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    status: raw.paused ? 'Paused' : ready >= want ? 'Ready' : 'Pending',
    replicas: want,
    ready: `${ready}/${want}`,
    updated: raw.updated != null ? String(raw.updated) : '—',
    strategy: raw.strategy || '—',
    age: relTime(raw.created),
    reason: raw.message || '',
  };
}

export function mapMigration(raw, i) {
  const id = raw.id || raw.name || `mig-${i}`;
  return {
    id,
    name: id,
    ns: raw.namespace || 'default',
    status: raw.status || 'Unknown',
    vm: raw.vm_name || raw.vm || '—',
    source: raw.source_node || '—',
    target: raw.target_node || '—',
    type: raw.migration_type || 'live',
    progress: raw.progress_percent != null ? `${raw.progress_percent}%` : '—',
    age: raw.started_at || '—',
    reason: raw.message || '',
  };
}

export function mapCatalogTemplate(raw, i, sizing) {
  const name = raw.name || `tpl-${i}`;
  const size = sizing?.[name];
  return {
    id: name,
    name,
    os: raw.family || raw.os || raw.description || '—',
    cpu: size ? (size.cpu ?? size.default_cpus ?? '—') : '—',
    ram: size ? parseMemGi(size.memory || size.default_memory) : '—',
    disk: size ? parseDiskGb(size.disk || size.default_disk_size) : '—',
    // The catalog CRD does not carry the login user; the built-in row of the same name does.
    loginUser: size?.login_user || '',
    uses: '—',
    ci: '—',
    catalog: true,
    tags: (raw.tags || []).join(', ') || '—',
  };
}

export function mapDataSource(raw, i) {
  const name = raw.name || raw.metadata?.name || `ds-${i}`;
  const ns = raw.namespace || raw.metadata?.namespace || 'default';
  return {
    id: `${ns}/${name}`,
    name,
    ns,
    cls: ns,
    prov: raw.source || raw.pvc || '—',
    total: raw.size || '—',
    used: 0,
    vols: '—',
  };
}

// Enterprise workflows: assessments read/evaluate; power submission mutates.
export const enterpriseCapabilities = () => request('/api/v1/enterprise/capabilities');
export const enterpriseAssessment = (kind, payload) => request(assessmentPath(kind), {method:'POST',body:JSON.stringify(payload)});
export const enterpriseOperations = (namespace) => request(`/api/v1/enterprise/operations?${operationQuery(namespace)}`);
export const enterpriseSubmit = (payload) => request(`/api/v1/enterprise/operations?${operationQuery(payload.namespace)}`, {method:'POST',body:JSON.stringify(payload)});
export const enterpriseCancel = (namespace,id) => request(`/api/v1/enterprise/operations/${encodeURIComponent(id)}/cancel?${operationQuery(namespace)}`, {method:'POST'});

// ── Copilot agent: plan → approve → execute (docs/COPILOT_AGENT.md) ──
const COPILOT = '/api/v1/experience/copilot';

Object.assign(api, {
  copilotChat: async (query, history = []) =>
    unwrap(
      await request(`${COPILOT}/chat`, {
        method: 'POST',
        timeout: 120_000,
        body: JSON.stringify({
          query,
          namespace: 'all',
          messages: history.slice(-8).map((m) => ({ role: m.role, content: m.content })),
        }),
      }),
    ),
  executePlan: async (id, confirmNames = [], confirmCount = null) =>
    unwrap(
      await request(`${COPILOT}/plans/${encodeURIComponent(id)}/execute`, {
        method: 'POST',
        body: JSON.stringify({
          confirm_names: confirmNames,
          ...(confirmCount == null ? {} : { confirm_count: confirmCount }),
          stop_on_error: true,
        }),
      }),
    ),
  cancelPlan: async (id) => unwrap(await request(`${COPILOT}/plans/${encodeURIComponent(id)}`, { method: 'DELETE' })),
  getPlan: async (id) => unwrap(await request(`${COPILOT}/plans/${encodeURIComponent(id)}`)),
  listPlans: async (status = 'pending') =>
    unwrap(await request(`${COPILOT}/plans?status=${encodeURIComponent(status)}`)),
  undoPlan: async (id) =>
    unwrap(await request(`${COPILOT}/plans/${encodeURIComponent(id)}/undo`, { method: 'POST' })),
  approvePlan: async (id) =>
    unwrap(await request(`${COPILOT}/plans/${encodeURIComponent(id)}/approve`, { method: 'POST' })),
});

/** First-run setup wizard. Public until setup completes; after the code check it sends the setup token. */
const setupHeaders = (token) => (token ? { 'X-Setup-Token': token } : {});
const setupPost = (path, body, token) =>
  request(`/api/v1/setup/${path}`, { method: 'POST', body: JSON.stringify(body || {}), headers: setupHeaders(token), skipAuth: true });
export const setupApi = {
  status: () => request('/api/v1/setup/status', { skipAuth: true, timeout: HEALTH_TIMEOUT_MS }),
  verify: (code) => setupPost('verify', { code }),
  organization: (token, body) => setupPost('organization', body, token),
  admin: (token, body) => setupPost('admin', body, token),
  backup: (token, body) => setupPost('backup', body, token),
  backupTest: (token, body) => setupPost('backup/test', body, token),
  complete: (token) => setupPost('complete', {}, token),
};

/** Plain-English health checks and audited one-click fixes. */
export const healthApi = {
  checks: () => request('/api/v1/health/checks'),
  fix: (id) => request(`/api/v1/health/fix/${encodeURIComponent(id)}`, { method: 'POST', body: '{}' }),
};

/**
 * Everything that deletes, destroys, detaches or reboots. Only destructive.js may import this object
 * (a test enforces it), so no screen can reach one of these without a confirmation dialog.
 */
export const destructiveApi = {
  revokeSession: (id) => request(`/api/v1/auth/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  revokeUserSessions: (user) => request('/api/v1/auth/sessions/revoke-user', { method: 'POST', body: JSON.stringify({ user }) }),
  revokeAllSessions: (body) => request('/api/v1/auth/sessions/revoke-all', { method: 'POST', body: JSON.stringify(body) }),
  revokeScimToken: () => request('/api/v1/auth/scim-token', { method: 'DELETE' }),
  mfaRemovePasskey: (id, code) => mfaPost('webauthn/remove', { id, code }),
  mfaReset: (user) =>
    request(`/api/v1/auth/mfa/admin/users/${encodeURIComponent(user)}/reset`, {
      method: 'POST',
      body: JSON.stringify({ dry_run: false, confirm: user }),
    }),
  restoreState: (body) => request('/api/v1/state-backup/restore', { method: 'POST', body: JSON.stringify(body), timeout: 120000 }),
  deleteVm: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteSnapshot: (ns, name) =>
    request(`/api/v1/snapshots/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/delete`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  deleteBackup: (id, ns = '') =>
    request(`/api/v1/backups/${encodeURIComponent(id)}${ns ? `?namespace=${encodeURIComponent(ns)}` : ''}`, { method: 'DELETE' }),
  restoreBackup: (id, ns = '') =>
    request(`/api/v1/backups/${encodeURIComponent(id)}/restore${ns ? `?namespace=${encodeURIComponent(ns)}` : ''}`, { method: 'POST', body: JSON.stringify({}) }),
  deletePowerSchedule: (ns, id) =>
    request(`/api/v1/power-schedules/${encodeURIComponent(ns)}/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  deleteBackupSchedule: (ns, name) =>
    request(`/api/v1/backup-schedules/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deletePvc: (ns, name) =>
    request(`/api/v1/storage/pvcs/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  rebootNode: (name) =>
    request(`/api/v1/nodes/${encodeURIComponent(name)}/reboot`, {
      method: 'POST',
      body: JSON.stringify({ confirm: true }),
    }),
  deleteContainer: (ns, name) => request(`/api/v1/containers/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deletePod: (ns, name) =>
    request(`/api/v1/pods/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteMachineImage: (name) => request(`/api/v1/machine-images/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteStoredImage: (name) => request(`/api/v1/image-store/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteImageCapture: (image) => request(`/api/v1/image-captures/${encodeURIComponent(image)}`, { method: 'DELETE' }),
  deleteNad: (ns, name) =>
    request(`/api/v1/network/nads/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteTemplate: (name) =>
    request(`/api/v1/crds/templates/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteExpose: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/expose`, {
      method: 'DELETE',
    }),
  deleteRdpExpose: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/rdp-expose`, {
      method: 'DELETE',
    }),
  deleteInstanceType: (name, namespace = 'default') =>
    request(`/api/v1/instance-types/${encodeURIComponent(name)}?namespace=${encodeURIComponent(namespace)}`, {
      method: 'DELETE',
    }),
  rebootGuest: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/guest-agent/reboot`, { method: 'POST' }),
  disableRdpGuest: (ns, name) =>
    request(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/guest-agent/disable-rdp`, {
      method: 'POST',
      body: JSON.stringify({}),
    }),
  retryImport: (ns, name) =>
    request(`/api/v1/imports/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/retry`, { method: 'POST', body: JSON.stringify({}) }),
  deleteImport: (ns, name) =>
    request(`/api/v1/imports/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  revokeApiKey: (id) => request(`/api/v1/auth/api-keys/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  deleteAtlasSnapshot: (id) =>
    request(`/api/v1/atlas/snapshots/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  cancelMigration: (ns, vm, id) =>
    request(
      `/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(vm)}/migrations/${encodeURIComponent(id)}`,
      { method: 'DELETE' },
    ),
  deleteBudget: (name) => request(`/api/v1/costs/budgets/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteUser: (username) => request(`/api/v1/auth/users/${encodeURIComponent(username)}`, { method: 'DELETE' }),
  deleteTenant: (id) => request(`/api/v1/tenants/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  deleteGroup: (name) => request(`/api/v1/groups/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  removeGroupMember: (name, user) =>
    request(`/api/v1/groups/${encodeURIComponent(name)}/members/${encodeURIComponent(user)}`, { method: 'DELETE' }),
  deleteAutomationRule: (name) => request(`/api/v1/automation/rules/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteWorkflow: (name) => request(`/api/v1/automation/workflows/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  applyBalancerMove: (id) =>
    request(`/api/v1/balancer/suggestions/${encodeURIComponent(id)}/apply`, { method: 'POST', body: JSON.stringify({ dry_run: false, confirm: id }) }),
  deleteAutoscalerPolicy: (name) => request(`/api/v1/autoscaler/policies/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  clearLease: (ns, name) =>
    request(`/api/v1/machines/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/lease`, { method: 'DELETE' }),
  deleteMachineGroup: (name) => request(`/api/v1/machine-groups/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  applyMachineGroup: (name, action, confirm) =>
    request(`/api/v1/machine-groups/${encodeURIComponent(name)}/actions/${encodeURIComponent(action)}`, {
      method: 'POST',
      body: JSON.stringify({ dryRun: false, confirm }),
    }),
  executeChange: (id, body) =>
    request(`/api/v1/change-requests/${encodeURIComponent(id)}/execute`, { method: 'POST', body: JSON.stringify(body), timeout: 120000 }),
  deleteMaintenanceWindow: (name) => request(`/api/v1/maintenance-windows/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  setWindowPolicy: (mode) => request('/api/v1/maintenance-windows/policy', { method: 'PUT', body: JSON.stringify({ mode }) }),
  fenceNode: (node, body) =>
    request(`/api/v1/fencing/nodes/${encodeURIComponent(node)}/fence`, { method: 'POST', body: JSON.stringify(body) }),
  unfenceNode: (node, body) =>
    request(`/api/v1/fencing/nodes/${encodeURIComponent(node)}/unfence`, { method: 'POST', body: JSON.stringify(body) }),
  enableRemediation: (body) => request('/api/v1/remediation/enable', { method: 'POST', body: JSON.stringify(body) }),
  deleteRemediationRule: (name) => request(`/api/v1/remediation/rules/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  startRestore: (body) => request('/api/v1/restore/start', { method: 'POST', body: JSON.stringify(body) }),
  abortRestore: (id) =>
    request(`/api/v1/restore/runs/${encodeURIComponent(id)}/abort`, { method: 'POST', body: JSON.stringify({}) }),
  deleteDiscoverySource: (name) => request(`/api/v1/discovery/sources/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  /** Creates Machines through the import path. Needs the reviewed plan_hash and the typed phrase. */
  startDiscoveryMigration: (body) =>
    request('/api/v1/discovery/migrate', { method: 'POST', body: JSON.stringify({ ...body, dry_run: false }) }),
  /** Stops a running job before its next VM. Machines already created are kept. */
  abortDiscoveryJob: (id) =>
    request(`/api/v1/discovery/migrate/${encodeURIComponent(id)}/abort`, { method: 'POST', body: JSON.stringify({}) }),
  /** Continues an interrupted or aborted job; it creates the Machines that are still pending. */
  resumeDiscoveryJob: (id) =>
    request(`/api/v1/discovery/migrate/${encodeURIComponent(id)}/resume`, { method: 'POST', body: JSON.stringify({}) }),
  startBatchMigration: (body) => request('/api/v1/migrations/batch', { method: 'POST', body: JSON.stringify(body) }),
  abortBatchMigration: (id) =>
    request(`/api/v1/migrations/batch/${encodeURIComponent(id)}/abort`, { method: 'POST', body: JSON.stringify({}) }),
  /** Removes a manual status, so the component shows what the recording says again. */
  clearStatusOverride: (id) =>
    request(`/api/v1/status-page/components/${encodeURIComponent(id)}/override`, { method: 'DELETE' }),
  /** Makes the status page readable by anyone; `confirm` is the page title typed in full. */
  publishStatusPage: (planHash, confirm) =>
    request('/api/v1/status-page/publish', { method: 'POST', body: JSON.stringify({ planHash, confirm }) }),
  deleteDrPlan: (name) => request(`/api/v1/dr/plans/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  /** Creates throwaway copies of the plan's machines and deletes them again; `confirm` is the plan name. */
  runDrTest: (name, confirm) =>
    request(`/api/v1/dr/plans/${encodeURIComponent(name)}/test`, { method: 'POST', body: JSON.stringify({ dryRun: false, confirm }) }),
  deleteClusterProfile: (name) => request(`/api/v1/cluster-profiles/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  removeContentKey: (id) => request(`/api/v1/content-library/keys/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  deleteContentDraft: (id) => request(`/api/v1/content-library/drafts/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  promoteContentDraft: (id) => request(`/api/v1/content-library/drafts/${encodeURIComponent(id)}/promote`, { method: 'POST', body: '{}' }),
  deleteClusterBlueprint: (name) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  /** Creates machines: the body must carry the plan hash and the typed blueprint name. */
  applyBlueprint: (name, body) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/apply`, { method: 'POST', body: JSON.stringify(body), timeout: 300000 }),
  deleteApp: (ns, name, deleteData = false) => request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}${deleteData ? '?delete_data=true' : ''}`, { method: 'DELETE' }),
  keepApp: (ns, name) => request(`/api/v1/apps/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/expiry`, { method: 'DELETE' }),
  deleteCustomTemplate: (name) => request(`/api/v1/custom-templates/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  /** Deletes the machines of a failed apply: the body carries the rollback plan's hash and the typed phrase. */
  rollbackBlueprintApply: (name, id, body) => request(`/api/v1/cluster-blueprints/${encodeURIComponent(name)}/apply/${encodeURIComponent(id)}/rollback`, { method: 'POST', body: JSON.stringify({ ...body, dry_run: false }), timeout: 300000 }),
  removeGitSource: (name) => request(`/api/v1/git-template-sources/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  revokeComplianceWaiver: (id) => request(`/api/v1/compliance/waivers/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  deleteChannel: (name) => request(`/api/v1/notification-channels/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteQuota: (ns, name) => request(`/api/v1/quotas/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteLimitRange: (ns, name) => request(`/api/v1/limit-ranges/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  reclaimOrphans: async ({ namespace = 'all' } = {}) =>
    unwrap(await request(`/api/v1/storage/orphans?namespace=${encodeURIComponent(namespace)}&confirm=true`, { method: 'DELETE' })) || {},
  deleteSnapshotSchedule: (ns, name) =>
    request(`/api/v1/snapshot-schedules/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteDiagnostics: async (ns, name, token) =>
    unwrap(await request(`${vmPath(ns, name)}/diagnostics/${encodeURIComponent(token)}`, { method: 'DELETE' })),
  deleteNetworkPolicy: async (ns, name) =>
    unwrap(await request(`${vmPath(ns, name)}/network-policy`, { method: 'DELETE' })),
  clearVmEgress: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/egress`, { method: 'DELETE' })),
  endVmEgressGrant: async (ns, name) => unwrap(await request(`${vmPath(ns, name)}/egress/grant`, { method: 'DELETE' })),
  cancelVmMigration: (ns, name, mig) =>
    request(`${vmPath(ns, name)}/migrations/${encodeURIComponent(mig)}`, { method: 'DELETE' }),
  hotremoveVolume: (ns, name, volumeName) =>
    request(`${vmPath(ns, name)}/volumes/hotremove`, { method: 'POST', body: JSON.stringify({ volume_name: volumeName }) }),
  deleteModel: (ns, name) =>
    request(`/api/v1/ai/models/${encodeURIComponent(ns)}/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deleteSandbox: (id) => request(`/api/v1/sandboxes/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  bulkDeleteVms: (namespace, names) => bulkVms(namespace, names, 'delete'),
};
