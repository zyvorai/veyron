export const CL_NOTE = 'Tested with fakes, not verified on a live cluster. Imported bundles and git files are stored as drafts; nothing is applied automatically.';
export const GIT_NOTE = 'Read-only pull over https of templates/ and blueprints/, pinned to a commit and stored as unsigned drafts. Needs git in the API image; without it sync answers "not implemented".';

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
