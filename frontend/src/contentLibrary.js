export const CL_NOTE = 'Tested with fakes, not verified on a live cluster. Imported bundles and git files are stored as drafts; nothing is applied automatically.';
export const GIT_NOTE = 'Read-only pull over https of templates/ and blueprints/, pinned to a commit and stored as unsigned drafts. Needs git in the API image; without it sync answers "not implemented".';

export const TEMPLATE_NOTE = 'A custom template is a size preset. Give it a boot image (a container disk such as quay.io/containerdisks/fedora:45) and a machine made from it boots that distribution; leave the image empty and the machine gets one blank disk to install onto. Built-in template names cannot be used. Tested with fakes, not verified on a live cluster.';

const SIZE = /^\d+(Mi|Gi|Ti|M|G|T)$/;
// Empty is fine; otherwise a registry host first and a tag or sha256 digest, no scheme (the API checks the same rules).
const IMAGE_REF = /^$|^(?!.*:\/\/)(?=[^/]+\/)[A-Za-z0-9._-]*(\.|:|localhost)[A-Za-z0-9._:-]*\/[A-Za-z0-9._\/-]+(:[A-Za-z0-9._-]+|@sha256:[0-9a-fA-F]{64})$/;

export function templateFields() {
  return [
    { name: 'name', label: 'Name (lowercase letters, digits, -)', validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(v).trim()) ? null : 'Use lowercase letters, digits and -') },
    { name: 'description', label: 'Description', validate: (v) => (String(v).trim() ? null : 'Required') },
    { name: 'cpus', label: 'vCPUs (1-256)', defaultValue: '2', validate: (v) => (Number.isInteger(Number(v)) && Number(v) >= 1 && Number(v) <= 256 ? null : 'A whole number from 1 to 256') },
    { name: 'memory', label: 'Memory (4Gi, 512Mi)', defaultValue: '4Gi', validate: (v) => (SIZE.test(String(v).trim()) ? null : 'Like 4Gi') },
    { name: 'disk_size', label: 'Disk size (40Gi, 500G)', defaultValue: '40Gi', validate: (v) => (SIZE.test(String(v).trim()) ? null : 'Like 40Gi') },
    { name: 'image', label: 'Boot image (optional): registry/repo:tag, e.g. quay.io/containerdisks/fedora:45', validate: (v) => (IMAGE_REF.test(String(v || '').trim()) ? null : 'Like quay.io/containerdisks/fedora:45 (a registry host, a repository and a :tag or @sha256: digest; no https://)'), required: false },
    { name: 'os_type', label: 'OS type (optional, e.g. linux, windows)', required: false },
    { name: 'tags', label: 'Tags (comma separated)', required: false },
  ];
}

export function templateBody(f) {
  const body = {
    name: String(f.name).trim(),
    description: String(f.description).trim(),
    cpus: Number(f.cpus),
    memory: String(f.memory).trim(),
    disk_size: String(f.disk_size).trim(),
  };
  if (String(f.image || '').trim()) body.image = String(f.image).trim();
  if (String(f.os_type || '').trim()) body.os_type = String(f.os_type).trim();
  const tags = String(f.tags || '').split(',').map((t) => t.trim()).filter(Boolean);
  if (tags.length) body.tags = tags;
  return body;
}

/** Whether an apply result carries a rollback offer (only a failed apply that created something does). */
export function rollbackOffer(result) {
  if (!result || result.dryRun !== false || !result.rollback?.offered || !result.applyId) return null;
  return { id: result.applyId, created: result.outcome?.created || [], failed: result.outcome?.failed || [] };
}

/** The body of a real rollback: the plan's hash and its typed phrase; never sent without both. */
export function rollbackBody(plan, typed) {
  return { plan_hash: plan.hash, confirm: String(typed || '').trim() };
}

/** Parse a pasted or uploaded bundle. Never throws. */
export function parseBundleText(text) {
  const t = String(text || '').trim();
  if (!t) return { ok: false, error: 'Paste or choose a bundle file.' };
  if (t.length > 512 * 1024) return { ok: false, error: 'A bundle is at most 512 KiB.' };
  try {
    const bundle = JSON.parse(t);
    if (!bundle || typeof bundle !== 'object' || Array.isArray(bundle)) return { ok: false, error: 'A bundle is a JSON object.' };
    return { ok: true, bundle };
  } catch (e) {
    return { ok: false, error: `Not valid JSON: ${e.message}` };
  }
}

/** How a verification result reads. A bundle that is not signed by a trusted key is never worded as trusted. */
export function trustInfo(trust) {
  const state = trust?.state || trust;
  if (state === 'signed' || String(state).startsWith('verified')) return { label: 'Signed, trusted key', tone: 'ok', trusted: true };
  if (state === 'unknown_key' || String(state).startsWith('unknown-key')) return { label: 'Unknown key', tone: 'warn', trusted: false };
  if (state === 'git-unsigned') return { label: 'Git, unsigned', tone: 'warn', trusted: false };
  return { label: 'Unsigned', tone: 'warn', trusted: false };
}

/** The body of an import. Unsigned needs the bundle name typed; this never sets allow_unsigned on its own. */
export function importBody(bundle, allowUnsigned, confirm) {
  const body = { bundle };
  if (allowUnsigned) {
    body.allow_unsigned = true;
    body.confirm = String(confirm || '').trim();
  }
  return body;
}

/** Applying a blueprint is a dry run unless the plan hash and the typed name are sent. */
export function applyBody(namespace, plan, name, real) {
  const body = { namespace, prefix: plan?.prefix, start: !!plan?.start, dry_run: !real };
  if (real) {
    body.plan_hash = plan.hash;
    body.confirm = name;
  }
  return body;
}

export function sourceBody(f) {
  const body = { name: String(f.name).trim(), url: String(f.url).trim() };
  if (String(f.ref || '').trim()) body.ref = String(f.ref).trim();
  if (String(f.allowPrivate || '').trim().toLowerCase() === 'yes') {
    body.allow_private = true;
    body.confirm = body.name;
  }
  return body;
}

export function sourceFields() {
  return [
    { name: 'name', label: 'Source name (lowercase letters, digits, -)', validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(v).trim()) ? null : 'Use lowercase letters, digits and -') },
    { name: 'url', label: 'Repository URL (https only, no user name or password)', validate: (v) => (/^https:\/\/[^\s@]+$/.test(String(v).trim()) ? null : 'An https:// URL without credentials') },
    { name: 'ref', label: 'Branch, tag or commit (empty = main)' },
    { name: 'allowPrivate', label: 'Allow private or internal addresses? type yes or leave empty' },
  ];
}

export const EXPORT_NOTE = 'The bundle is NOT signed and the server holds no signing key. Sign it on your own machine: veyron bundle-keygen --out key.pem (prints the public key), then veyron bundle-sign bundle.json --key key.pem --out signed.json. Trust the public key on the cluster that imports it.';

const list = (v) => String(v || '').split(',').map((x) => x.trim()).filter(Boolean);

export function exportFields() {
  return [
    { name: 'name', label: 'Bundle name (lowercase letters, digits, -)', validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(v).trim()) ? null : 'Use lowercase letters, digits and -') },
    { name: 'version', label: 'Version', validate: (v) => (String(v).trim() ? null : 'Required') },
    { name: 'publisher', label: 'Publisher (optional)' },
    { name: 'blueprints', label: 'Cluster blueprints to include (comma separated)' },
    { name: 'profiles', label: 'Cluster profiles to include (comma separated)' },
  ];
}

export function exportBody(f) {
  const body = { name: String(f.name).trim(), version: String(f.version).trim(), blueprints: list(f.blueprints), profiles: list(f.profiles) };
  if (String(f.publisher || '').trim()) body.publisher = String(f.publisher).trim();
  return body;
}

const num = (v) => (/^\d+$/.test(String(v).trim()) ? null : 'A whole number');

export function profileFields(p) {
  const d = p || {};
  return [
    ...(p ? [] : [{ name: 'name', label: 'Name (lowercase letters, digits, -)', validate: (v) => (/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(String(v).trim()) ? null : 'Use lowercase letters, digits and -') }]),
    { name: 'description', label: 'Description', defaultValue: d.description, validate: (v) => (String(v).trim() ? null : 'Required') },
    { name: 'cpu_cores', label: 'CPU cores', defaultValue: d.cpu_cores !== undefined ? String(d.cpu_cores) : '2', validate: num },
    { name: 'cpu_sockets', label: 'CPU sockets', defaultValue: d.cpu_sockets !== undefined ? String(d.cpu_sockets) : '1', validate: num },
    { name: 'cpu_threads', label: 'Threads per core', defaultValue: d.cpu_threads !== undefined ? String(d.cpu_threads) : '1', validate: num },
    { name: 'memory', label: 'Memory (4Gi, 512Mi)', defaultValue: d.memory, validate: (v) => (/^\d+(Mi|Gi|Ti|M|G|T)$/.test(String(v).trim()) ? null : 'Like 4Gi') },
    { name: 'disk_size', label: 'Disk size (20Gi, 500G)', defaultValue: d.disk_size, validate: (v) => (/^\d+(Mi|Gi|Ti|M|G|T)$/.test(String(v).trim()) ? null : 'Like 20Gi') },
    { name: 'use_cases', label: 'Use cases (comma separated)', defaultValue: (d.use_cases || []).join(', ') },
    { name: 'recommended_os', label: 'Recommended OS (comma separated)', defaultValue: (d.recommended_os || []).join(', ') },
  ];
}

export function profileBody(f, name) {
  const body = {
    description: String(f.description).trim(),
    cpu_cores: Number(f.cpu_cores),
    cpu_sockets: Number(f.cpu_sockets),
    cpu_threads: Number(f.cpu_threads),
    memory: String(f.memory).trim(),
    disk_size: String(f.disk_size).trim(),
    use_cases: list(f.use_cases),
    recommended_os: list(f.recommended_os),
  };
  body.name = name || String(f.name).trim();
  return body;
}

/** The editor text of a blueprint, and back. Never throws. */
export function blueprintText(bp) {
  return JSON.stringify(bp, null, 2);
}

export function parseBlueprintText(text) {
  try {
    const bp = JSON.parse(String(text));
    if (!bp || typeof bp !== 'object' || Array.isArray(bp)) return { ok: false, error: 'A blueprint is a JSON object.' };
    return { ok: true, blueprint: bp };
  } catch (e) {
    return { ok: false, error: `Not valid JSON: ${e.message}` };
  }
}
