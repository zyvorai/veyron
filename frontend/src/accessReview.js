// The credential and access review (GET /auth/access-review) as list rows for the Settings page.
// Only what needs a look is listed; the counts and the honest limits go in the note.

const FLAG_TEXT = {
  full_admin: 'Admin on every namespace and route group',
  break_glass: 'Break-glass key in use: confirm the incident is over, then revoke it',
  no_expiry: 'Never expires',
  long_lived: 'Old key: consider rotating it',
  admin_no_mfa: 'Admin without a second factor',
  mfa_enrolment_unfinished: 'Second-factor enrolment not finished',
};

export const flagText = (f) => FLAG_TEXT[f] || f;

const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function reviewNote(r) {
  if (!r) return '';
  const s = r.summary || {};
  const flagged = (s.flagged_keys || 0) + (s.flagged_users || 0);
  const head = `${plural(s.active_keys || 0, 'active key')} and ${plural(s.users || 0, 'local user')}: ${flagged ? `${plural(flagged, 'needs a look', 'need a look')}` : 'nothing flagged'}.`;
  return `${head} Veyron does not record when a key was last used, so unused keys are not listed. Users that sign in only through SCIM or SSO are not included. CSV for evidence: GET /api/v1/auth/access-review?format=csv.`;
}

const keySub = (k) => {
  const bits = [k.role, k.scopes?.length ? `namespaces ${k.scopes.join(', ')}` : 'all namespaces', `${k.age_days} days old`];
  bits.push(k.expires_at ? `expires ${String(k.expires_at).slice(0, 10)}` : 'no expiry');
  return `${bits.join(' · ')} — ${k.flags.map(flagText).join('; ')}`;
};

/** Rows for ManagedList: flagged keys first, then flagged users. */
export function reviewItems(r) {
  if (!r) return [];
  const keys = (r.keys || []).filter((k) => k.flags?.length).map((k) => ({ key: `key:${k.id}`, title: `Key ${k.name}`, sub: keySub(k) }));
  const users = (r.users || []).filter((u) => u.flags?.length).map((u) => ({
    key: `user:${u.username}`,
    title: `User ${u.username}`,
    sub: `${u.role} · second factor: ${u.mfa} — ${u.flags.map(flagText).join('; ')}`,
  }));
  return [...keys, ...users];
}
