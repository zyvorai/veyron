// Identity helpers: SSO sign-in, sessions and SCIM (see docs/identity.md). Pure, so they are tested without a browser.

export const SSO_VERIFICATION = 'Not verified against a real identity provider; tested against a fake one.';
export const SCIM_PATH = '/scim/v2';

const SSO_ERRORS = {
  state_mismatch: 'The sign-in was not started from this browser, or took too long. Start it again.',
  idp_denied: 'The identity provider did not allow the sign-in.',
  idp_unreachable: 'The identity provider could not be reached.',
  idp_misconfigured: 'The identity provider is not set up correctly for Veyron.',
  code_rejected: 'The identity provider rejected the sign-in.',
  user_disabled: 'This account has been disabled.',
  no_role: 'Your account is not in a group that may use Veyron. Ask an admin.',
  id_token_expired: 'The sign-in expired. Start it again.',
  nonce_mismatch: 'The sign-in could not be verified. Start it again.',
  rate_limited: 'Too many sign-in attempts. Try again in a few minutes.',
  not_configured: 'Single sign-on is not fully configured on this server.',
  session_store_unavailable: 'Veyron could not record the session. Try again shortly.',
};

/** What to tell the person for a short error code from the callback. Unknown codes get a generic line. */
export function ssoErrorMessage(code) {
  return SSO_ERRORS[code] || 'Single sign-on failed. Try again, or sign in with a password.';
}

/** `#sso_token=...` or `#sso_error=...` as left by the callback; null for anything else. */
export function parseSsoHash(hash) {
  const raw = String(hash || '').replace(/^#/, '');
  if (!raw.startsWith('sso_')) return null;
  const params = new URLSearchParams(raw);
  const token = params.get('sso_token');
  if (token && /^[\w-]+\.[\w-]+\.[\w-]+$/.test(token)) return { token };
  const error = params.get('sso_error');
  if (error && /^[a-z_]{1,40}$/.test(error)) return { error };
  return { error: 'unknown' };
}

/** Claims of a JWT for display only; the server checks the signature on every request. */
export function jwtClaims(token) {
  try {
    const b = String(token).split('.')[1].replace(/-/g, '+').replace(/_/g, '/');
    return JSON.parse(atob(b + '='.repeat((4 - (b.length % 4)) % 4)));
  } catch {
    return {};
  }
}

let pendingError = '';

/**
 * Called once before the console decides whether you are signed in. Takes a token or error from the
 * address bar and removes it from the URL and history at once.
 */
export function consumeSsoHash({ location = window.location, history = window.history, setToken, setAuthUser } = {}) {
  const found = parseSsoHash(location.hash);
  if (!found) return null;
  history.replaceState(null, '', `${location.pathname}${location.search}`);
  if (found.token) {
    const c = jwtClaims(found.token);
    setToken(found.token);
    setAuthUser({ username: c.sub || 'sso', display_name: c.sub || 'sso', role: c.role || 'readonly' });
  } else {
    pendingError = ssoErrorMessage(found.error);
  }
  return found;
}

/** The message from a failed SSO attempt, once. */
export function takeSsoError() {
  const e = pendingError;
  pendingError = '';
  return e;
}

export const ssoLoginUrl = (config, ret = '/console/') =>
  `${config?.login_url || '/api/v1/auth/sso/login'}?return=${encodeURIComponent(ret)}`;

/** Button label for the sign-in page. */
export const ssoButtonLabel = (config) => `Sign in with ${config?.provider_name || 'SSO'}`;

const when = (iso) => (iso ? new Date(iso).toLocaleString() : '-');

/** One row of the sessions table. */
export function sessionRow(s) {
  return {
    id: s.id,
    user: s.user,
    role: s.role,
    via: s.source === 'sso' ? 'SSO' : 'Password',
    since: when(s.issued_at),
    expires: when(s.expires_at),
    from: s.ip || 'unknown',
    agent: s.user_agent || '',
  };
}

export function revokeSessionPrompt(row) {
  return {
    title: `Sign out ${row.user}?`,
    message: `${row.user} (${row.via}, from ${row.from}) is signed out of Veyron on their next request. They can sign in again.`,
    confirmLabel: 'Sign out',
  };
}

export function revokeUserPrompt(user, count) {
  return {
    title: `Sign out ${user} everywhere?`,
    message: `All ${count} session${count === 1 ? '' : 's'} of ${user} end on their next request. They can sign in again unless their account is disabled.`,
    confirmLabel: 'Sign out everywhere',
  };
}

/** `plan` is the dry-run answer of POST /auth/sessions/revoke-all. */
export function revokeAllPrompt(plan) {
  const n = plan?.would_revoke ?? 0;
  return {
    title: `Sign out all ${n} session${n === 1 ? '' : 's'}?`,
    message: `Emergency action: every signed-in person, including you, is signed out on their next request.\n\nPlan ${plan?.plan_hash}. If someone signs in or out before you confirm, the plan changes and nothing is revoked.`,
    confirmLabel: `Sign out all ${n}`,
  };
}

export const revokeAllBody = (plan) => ({ confirm: plan.plan_hash });

export function scimTokenSummary(status) {
  if (!status?.configured) return 'No SCIM token. Create one to let your identity provider provision users.';
  const t = status.token || {};
  return `Token ${t.id} created ${when(t.created_at)} by ${t.created_by}. It is stored hashed and cannot be shown again.`;
}

export const scimBaseUrl = (origin) => `${origin}${SCIM_PATH}`;

export function rotateScimPrompt(status) {
  return status?.configured
    ? { title: 'Replace the SCIM token?', message: 'The current token stops working at once and your identity provider cannot provision users until it is given the new one. The new token is shown once.', confirmLabel: 'Replace token' }
    : null;
}

export const revokeScimPrompt = () => ({
  title: 'Revoke the SCIM token?',
  message: 'Your identity provider can no longer create, update or disable users until you create a new token.',
  confirmLabel: 'Revoke token',
});
