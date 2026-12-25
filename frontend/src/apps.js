/** Catalog text is written with `code` marks; the console shows plain text. */
export const plainText = (t) => String(t || '').replace(/`/g, '');

export const APPS_NOTE = 'Deploy a popular container, or any image, as a Kubernetes Deployment with a Service. Pods run without root where the image allows it and have no host access. Passwords go into a Secret and are never returned by the API; a password you generate in the form is shown once, before you deploy.';

const NAME = /^[a-z0-9]([a-z0-9-]{0,50}[a-z0-9])?$/;
const SIZE = /^\d+(Mi|Gi|Ti|M|G|T)$/;
const ENV_KEY = /^[A-Za-z_][A-Za-z0-9_]*$/;
// A registry reference with an explicit tag or @sha256: digest. No URL, no spaces (the API checks the same rules).
export const IMAGE_REF = /^(?!.*:\/\/)(?!.*\/\/)[A-Za-z0-9._/-]+(:[A-Za-z0-9._-]+|:[0-9]+\/[A-Za-z0-9._/-]+:[A-Za-z0-9._-]+)$|^[A-Za-z0-9._/:-]+@sha256:[0-9a-fA-F]{64}$/;

export const EXPOSE_OPTIONS = [
  { value: 'cluster', label: 'Inside the cluster only (ClusterIP)' },
  { value: 'nodeport', label: 'Also on every node (NodePort)' },
  { value: 'none', label: 'No Service' },
];

/** `KEY=value, KEY2=value2` or one per line → { KEY: 'value' }, or an error string. */
export function parseEnv(text) {
  const out = {};
  const parts = String(text || '').split(/[\n,]/).map((s) => s.trim()).filter(Boolean);
  for (const p of parts) {
    const i = p.indexOf('=');
    if (i < 1) return { error: `"${p}" must look like KEY=value` };
    const k = p.slice(0, i).trim();
    if (!ENV_KEY.test(k)) return { error: `"${k}" is not a valid variable name` };
    out[k] = p.slice(i + 1);
  }
  return { env: out };
}

const nameField = (defaultValue) => ({
  name: 'name',
  label: 'Name (lowercase letters, digits, -)',
  defaultValue,
  validate: (v) => (NAME.test(String(v).trim()) ? null : 'Use up to 52 lowercase letters, digits and -'),
});
const nsField = { name: 'namespace', label: 'Namespace (must exist)', defaultValue: 'default', validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(v).trim()) ? null : 'A Kubernetes namespace name') };
const exposeField = { name: 'expose', label: 'Reach it from', options: EXPOSE_OPTIONS, defaultValue: 'cluster' };

/** "Keep for" choices at deploy. Setting one needs an admin, so only an admin is offered it. */
export const KEEP_FOR_OPTIONS = [
  { value: '', label: 'Until I remove it' },
  { value: '2', label: '2 hours' },
  { value: '8', label: '8 hours' },
  { value: '24', label: '24 hours' },
];
const keepForField = { name: 'keep_for', label: 'Keep for', options: KEEP_FOR_OPTIONS, defaultValue: '', required: false };

function withKeepFor(body, f) {
  const hours = Number(f.keep_for || 0);
  return hours ? { ...body, keep_for_hours: hours } : body;
}

/** The form for a catalog app: name, namespace, how to reach it, and (if it keeps data) how much. */
export function catalogFields(app, { canExpire = false } = {}) {
  const f = [nameField(app.id), nsField, exposeField];
  if (app.storage) f.push({ name: 'storage', label: `Storage (default ${app.storage.default_size}, mounted at ${app.storage.mount_path})`, defaultValue: app.storage.default_size, validate: (v) => (SIZE.test(String(v).trim()) ? null : 'Like 10Gi') });
  if (canExpire) f.push(keepForField);
  return f;
}

export function catalogBody(app, f) {
  const body = { app: app.id, name: String(f.name).trim(), namespace: String(f.namespace).trim(), expose: f.expose || 'cluster' };
  if (app.storage && String(f.storage || '').trim() && String(f.storage).trim() !== app.storage.default_size) body.storage = String(f.storage).trim();
  return withKeepFor(body, f);
}

/** The form for any other image. */
export function customFields({ canExpire = false } = {}) {
  return [
    nameField(''),
    nsField,
    { name: 'image', label: 'Image with a tag, e.g. ghcr.io/acme/web:1.4 (no URL)', validate: (v) => (IMAGE_REF.test(String(v).trim()) ? null : 'Like nginx:1.30 or ghcr.io/acme/web@sha256:… (a tag or digest is required)') },
    { name: 'port', label: 'Port the app listens on (blank for no Service)', required: false, validate: (v) => (!String(v).trim() || (Number.isInteger(Number(v)) && Number(v) >= 1 && Number(v) <= 65535) ? null : 'A port from 1 to 65535') },
    { name: 'replicas', label: 'Replicas (1-20)', defaultValue: '1', validate: (v) => (Number.isInteger(Number(v)) && Number(v) >= 1 && Number(v) <= 20 ? null : 'A whole number from 1 to 20') },
    { name: 'env', label: 'Environment (KEY=value, comma or line separated)', required: false, validate: (v) => parseEnv(v).error || null },
    { name: 'storage', label: 'Storage (optional, e.g. 5Gi; one replica)', required: false, validate: (v) => (!String(v).trim() || SIZE.test(String(v).trim()) ? null : 'Like 5Gi') },
    { name: 'mount_path', label: 'Mount path for the storage (e.g. /data)', required: false, validate: (v) => (!String(v).trim() || /^\/[^\s:]+$/.test(String(v).trim()) ? null : 'An absolute path') },
    exposeField,
    ...(canExpire ? [keepForField] : []),
  ];
}

export function customBody(f) {
  const body = { name: String(f.name).trim(), namespace: String(f.namespace).trim(), image: String(f.image).trim(), expose: f.expose || 'cluster' };
  if (String(f.port || '').trim()) body.port = Number(f.port);
  else body.expose = 'none';
  const replicas = Number(f.replicas || 1);
  if (replicas !== 1) body.replicas = replicas;
  const env = parseEnv(f.env).env;
  if (env && Object.keys(env).length) body.env = env;
  if (String(f.storage || '').trim()) {
    body.storage = String(f.storage).trim();
    if (String(f.mount_path || '').trim()) body.mount_path = String(f.mount_path).trim();
  }
  return withKeepFor(body, f);
}

/** "1 h 30 min", "45 min", "under a minute". */
export function durationText(seconds) {
  const min = Math.floor(seconds / 60);
  if (min < 1) return 'under a minute';
  const h = Math.floor(min / 60);
  if (!h) return `${min} min`;
  return min % 60 ? `${h} h ${min % 60} min` : `${h} h`;
}

/** What the Expires column says for an app, counted from `now` (ms). '' for an app with no expiry. */
export function expiryText(app, now = Date.now()) {
  const e = app?.expiry;
  if (!e) return '';
  const at = Date.parse(e.expires_at);
  if (!Number.isFinite(at)) return 'unknown';
  const left = (at - now) / 1000;
  const what = { remove: 'Removed', stop: 'Stops' }[e.on_expiry];
  if (left > 0) return what ? `${what} in ${durationText(left)}` : `Expires in ${durationText(left)}`;
  if (e.on_expiry === 'stop' && app.replicas === 0) return 'Expired, stopped';
  if (what) return `Expired, ${e.on_expiry === 'remove' ? 'removal' : 'stop'} pending`;
  return 'Expired';
}

/** One line for a deployed app's service column. */
export function serviceText(svc) {
  if (!svc) return 'none';
  if (svc.type === 'NodePort') return `NodePort ${svc.node_port ?? '…'} → ${svc.port}`;
  return `ClusterIP :${svc.port}`;
}

/** The first URL worth a one-click open, or null. Only real data from the API: nothing is guessed. */
export function openUrl(app) {
  const urls = app?.access?.urls || [];
  const best = urls.find((u) => u.scope === 'external') || urls[0];
  return best ? best.url : null;
}

/** Why an app has no link (the API's own note), or '' when it has one and nothing needs saying. */
export function accessNote(app) {
  if (openUrl(app)) return app.access?.note || '';
  return app?.access?.note || 'No externally reachable address.';
}

/** An image fixed by digest cannot be updated by pulling its tag again. */
export function updateBlock(app) {
  return app?.image_pinned ? 'Pinned by digest: there is no newer image to pull. Redeploy with a tag or a new digest.' : '';
}

/** Tail line count for the log view, kept in the API's 1..1000 range. */
export function clampTail(n) {
  const v = Math.trunc(Number(n));
  if (!Number.isFinite(v)) return 200;
  return Math.min(1000, Math.max(1, v));
}

/** The drift badge of an app: label, tone and a tooltip. `unknown` never claims drift. Values are never shown. */
export function driftBadge(app) {
  const d = app?.drift;
  if (!d || d.status === 'unknown' || !['in-sync', 'drifted'].includes(d.status)) {
    return { label: 'unknown', tone: 'muted', title: d?.note || 'Deployed before drift detection, so nothing is known about edits.' };
  }
  if (d.status === 'in-sync') return { label: 'in sync', tone: 'ok', title: 'Matches what Veyron applied (image, env, ports, resources, replicas, security).' };
  const fields = (d.differences || []).map((x) => `${x.field} (${x.change})`);
  return {
    label: 'drifted',
    tone: 'warn',
    title: fields.length ? `Edited since Veyron applied it: ${fields.join(', ')}. Values are not shown.` : d.note || 'Edited since Veyron applied it.',
  };
}
