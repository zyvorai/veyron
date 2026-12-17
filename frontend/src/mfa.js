// Second factor (TOTP, recovery codes, passkeys) for console sign-in: pure helpers and the sign-in steps.
// Passkeys (WebAuthn) are implemented but NOT verified with a real authenticator or browser.

export const MFA_SCOPE =
  'Applies to username and password sign-in. API keys, SCIM and automation tokens, and single sign-on are not affected.';
export const WEBAUTHN_NOTE =
  'Passkeys (WebAuthn): not verified on hardware. Tested only against a software fake authenticator and fixed test vectors, never with a real security key, passkey or browser. Algorithms ES256, EdDSA and RS256. Attestation signatures are checked but the certificate chain is not validated to a vendor root. Off until an admin sets VEYRON_WEBAUTHN_RP_ID and VEYRON_WEBAUTHN_ORIGINS.';
export const ATTESTATION_POLICY_NOTE =
  'When on, adding a passkey needs an attestation signature from a certificate (packed or fido-u2f). Security keys that send none, self attestation or another format are refused. The certificate chain is not validated to a vendor root, so this is a consistency check, not proof of a genuine device.';

/** One line per passkey: its algorithm and what was (not) verified about the authenticator. */
export function attestationLine(k) {
  const label = k.attestation_label || 'attestation: unknown';
  return `${k.algorithm || 'ES256'} · ${label}`;
}

// ---- passkeys: binary <-> base64url, and the browser calls (injected so they are testable) ----
export function b64urlToBytes(s) {
  const pad = '='.repeat((4 - (String(s).length % 4)) % 4);
  const bin = atob((String(s) + pad).replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}
export function bytesToB64url(buf) {
  const bytes = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
  let bin = '';
  bytes.forEach((b) => { bin += String.fromCharCode(b); });
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}
const withId = (d) => ({ ...d, id: b64urlToBytes(d.id) });
/** Server options (base64url) -> what navigator.credentials.create() wants. */
export const creationOptions = (pk) => ({
  ...pk,
  challenge: b64urlToBytes(pk.challenge),
  user: withId(pk.user),
  excludeCredentials: (pk.excludeCredentials || []).map(withId),
});
/** Server options (base64url) -> what navigator.credentials.get() wants. */
export const requestOptions = (pk) => ({
  ...pk,
  challenge: b64urlToBytes(pk.challenge),
  allowCredentials: (pk.allowCredentials || []).map(withId),
});
export const passkeysSupported = () => typeof navigator !== 'undefined' && !!navigator.credentials && typeof window !== 'undefined' && !!window.PublicKeyCredential;

/** Registers a passkey. `post(path, body)` calls the API; `credentials` is navigator.credentials. */
export async function addPasskey(post, credentials, code, name) {
  const begin = await post('webauthn/register/begin', { code });
  const cred = await credentials.create({ publicKey: creationOptions(begin.public_key) });
  return post('webauthn/register/finish', {
    challenge_id: begin.challenge_id,
    name,
    clientDataJSON: bytesToB64url(cred.response.clientDataJSON),
    attestationObject: bytesToB64url(cred.response.attestationObject),
  });
}

/** Signs in with a passkey (second step). `post` must send the public sign-in steps without a session. */
export async function passkeySignIn(post, credentials, mfaToken) {
  const begin = await post('webauthn/assert/begin', { mfa_token: mfaToken });
  const cred = await credentials.get({ publicKey: requestOptions(begin.public_key) });
  return post('webauthn/assert/finish', {
    mfa_token: mfaToken,
    challenge_id: begin.challenge_id,
    id: bytesToB64url(cred.rawId),
    clientDataJSON: bytesToB64url(cred.response.clientDataJSON),
    authenticatorData: bytesToB64url(cred.response.authenticatorData),
    signature: bytesToB64url(cred.response.signature),
  });
}
export const ROLE_CHOICES = ['readonly', 'write', 'admin'];

/** True when POST /auth/login answered with a second step instead of a session. */
export const needsSecondFactor = (d) => !!(d && (d.mfa_required || d.mfa_enrol_required));

/** `123 456` -> `123456`; a recovery code keeps its dash (the server ignores case, dashes and spaces). */
export function cleanCode(v) {
  const s = String(v ?? '').trim();
  return /^\d{3}\s\d{3}$/.test(s) ? s.replace(/\s/g, '') : s;
}

export const codeError = (v) => (cleanCode(v) ? null : 'Enter the code');

/** One line per code, for the "shown once" dialog and the download. */
export const recoveryText = (codes) => (Array.isArray(codes) ? codes.join('\n') : '');

export function statusLine(s) {
  if (!s) return '';
  if (s.locked) return 'Locked after too many wrong codes. Try again later, or ask an admin to reset it.';
  if (s.enabled) return `On. ${s.recovery_codes_remaining} recovery code${s.recovery_codes_remaining === 1 ? '' : 's'} left.`;
  if (s.enrolment_pending) return 'Set-up started but not confirmed, so it is not active.';
  return s.required_by_policy ? 'Required for your role: you will set it up at your next sign-in.' : 'Off.';
}

export const toggleRole = (roles, role) => (roles.includes(role) ? roles.filter((r) => r !== role) : [...roles, role].sort());

/** Admin-facing warning shown beside the policy. */
export function policyNote(roles) {
  if (!roles.length) return 'Off: nobody is required to use a second factor.';
  return `${roles.join(', ')} must use a second factor. Anyone without one sets it up at their next password sign-in, so nobody is locked out.`;
}

/** A thrown sign-in refusal the login form can show as is. */
export const mfaSignInError = (message) => Object.assign(new Error(message), { mfaMessage: message });

const MAX_TRIES = 5;

/**
 * Finishes a sign-in that needs a second step. `steps` are the API calls, `ui` the dialogs
 * (injected so this stays testable). Resolves with the session response; throws when cancelled.
 */
export async function completeSecondFactor(data, steps, ui) {
  const token = data.mfa_token;
  if (data.mfa_required) {
    // A passkey, when the account has one and the browser can use it. Cancelling falls back to a code.
    if (steps.passkey && Array.isArray(data.methods) && data.methods.includes('webauthn')) {
      try {
        return await steps.passkey(token);
      } catch (e) {
        if (e.status === 429) throw mfaSignInError(e.message || 'Too many wrong attempts. Try again later.');
      }
    }
    let retry = '';
    for (let i = 0; i < MAX_TRIES; i += 1) {
      const f = await ui.askForm({
        title: 'Two-step verification',
        message: `${retry}Enter the 6-digit code from your authenticator app, or a recovery code.`,
        confirmLabel: 'Verify',
        fields: [{ name: 'code', label: 'Code', validate: codeError }],
      });
      if (!f) throw mfaSignInError('Sign-in cancelled.');
      try {
        const out = await steps.verify(token, cleanCode(f.code));
        if (out?.warning) await ui.notice({ title: 'Recovery code used', message: out.warning });
        return out;
      } catch (e) {
        if (e.status === 429) throw mfaSignInError(e.message || 'Too many wrong codes. Try again later.');
        if (e.status !== 401) throw e;
        retry = 'That code was not accepted. ';
      }
    }
    throw mfaSignInError('Too many wrong codes. Sign in again.');
  }
  const begin = await steps.enrolBegin(token);
  let retry = '';
  for (let i = 0; i < MAX_TRIES; i += 1) {
    const f = await ui.askForm({
      title: 'Set up two-step verification',
      message: `${retry}An admin requires it for your role. In an authenticator app choose "enter a setup key" and use ${begin.secret} (or open ${begin.otpauth_uri}), then enter the 6-digit code it shows.`,
      confirmLabel: 'Confirm',
      fields: [{ name: 'code', label: 'Code', validate: codeError }],
    });
    if (!f) throw mfaSignInError('Sign-in cancelled.');
    try {
      const out = await steps.enrolConfirm(token, cleanCode(f.code));
      await ui.notice({
        title: 'Recovery codes',
        message: `Save these now; they are not shown again and each works once.\n\n${recoveryText(out.recovery_codes)}`,
      });
      return out;
    } catch (e) {
      if (e.status === 429) throw mfaSignInError(e.message || 'Too many wrong codes. Try again later.');
      if (e.status !== 401) throw e;
      retry = 'That code was not accepted. ';
    }
  }
  throw mfaSignInError('Too many wrong codes. Sign in again.');
}

/** SVG markup as an <img> source (no innerHTML). */
export const svgSrc = (svg) => (svg ? `data:image/svg+xml;utf8,${encodeURIComponent(svg)}` : '');
