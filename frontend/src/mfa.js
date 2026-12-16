// Second factor (TOTP + recovery codes) for console sign-in: pure helpers and the sign-in steps.
// WebAuthn is not built; the console says so wherever it would otherwise be offered.

export const MFA_SCOPE =
  'Applies to username and password sign-in. API keys, SCIM and automation tokens, and single sign-on are not affected.';
export const WEBAUTHN_NOTE =
  'Passkeys (WebAuthn) are not built in this release and have not been verified with a real authenticator. Use an authenticator app.';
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
