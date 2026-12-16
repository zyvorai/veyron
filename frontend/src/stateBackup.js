// Veyron state backup and restore (Settings). The server builds, encrypts, verifies and restores the
// bundle; these helpers only shape requests and words. A passphrase is sent in the request body and
// is never kept after the call.

export const MIN_PASSPHRASE = 12;

export const BACKUP_NOTE =
  'A backup holds Veyron’s own configuration (alert rules and channels, budgets, tenants, groups, schedules, settings), not VM data. '
  + 'Secrets (channel secrets, API key records, user accounts) are included only if you ask and give a passphrase; the file is then encrypted. '
  + 'Keep the passphrase: it cannot be recovered.';

export const passphraseError = (v) =>
  String(v || '').length >= MIN_PASSPHRASE ? null : `Use at least ${MIN_PASSPHRASE} characters`;

export function exportBody({ includeSecrets, passphrase }) {
  const body = { include_secrets: !!includeSecrets };
  if (passphrase) body.passphrase = passphrase;
  return body;
}

export function exportFileName(bundle, now = new Date()) {
  const stamp = String(bundle?.manifest?.created_at || now.toISOString()).replace(/[^0-9TZ]/g, '');
  return `veyron-state-${stamp}.json`;
}

/** Parse an uploaded file; throws a readable error when it is not a Veyron bundle. */
export function parseBundle(text) {
  let b;
  try {
    b = JSON.parse(text);
  } catch {
    throw new Error('That file is not JSON.');
  }
  const fmt = b?.manifest?.format;
  if (typeof fmt !== 'string' || !fmt.startsWith('veyron-state-backup/')) {
    throw new Error('That file is not a Veyron state backup.');
  }
  return b;
}

export const isEncrypted = (bundle) => !!bundle?.manifest?.encrypted;

export function restoreBody({ bundle, passphrase, overwrite, preview, confirm }) {
  const body = { bundle, overwrite: !!overwrite };
  if (passphrase) body.passphrase = passphrase;
  if (confirm) {
    body.confirm = true;
    body.preview_hash = preview?.preview_hash;
  }
  return body;
}

export function previewSummary(pv) {
  const c = pv?.counts || {};
  const parts = [
    `${c.create || 0} to create`,
    `${c.update || 0} to update`,
    `${c.merge || 0} to merge`,
    `${c.unchanged || 0} unchanged`,
    `${c.skipped || 0} skipped`,
  ];
  return `${parts.join(', ')}. Nothing is deleted.`;
}

/** Whether a restore would change anything. */
export const canRestore = (pv) => !!pv?.preview_hash && ((pv.counts?.create || 0) + (pv.counts?.update || 0) + (pv.counts?.merge || 0) > 0);

export const isChanged = (e) => e?.status === 409;

export function itemLine(i) {
  const act = i.added ? `${i.action} (+${i.added} records)` : i.action;
  return `${i.kind} ${i.name}: ${act}${i.reason ? `. ${i.reason}` : ''}`;
}

export function outcomeText(o) {
  const r = o?.restored || o || {};
  return `Restored: ${r.created || 0} created, ${r.updated || 0} updated, ${r.merged || 0} merged, ${r.unchanged || 0} unchanged, ${r.skipped || 0} skipped${r.failed ? `, ${r.failed} failed` : ''}.`;
}
