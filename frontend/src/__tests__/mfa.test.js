import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi, loginErrorMessage } from '../api.js';
import {
  ATTESTATION_POLICY_NOTE, addPasskey, attestationLine, b64urlToBytes, bytesToB64url, cleanCode, codeError, completeSecondFactor, creationOptions, needsSecondFactor, passkeySignIn, policyNote, requestOptions, recoveryText, statusLine, svgSrc, toggleRole,
} from '../mfa.js';

describe('mfa helpers', () => {
  it('spots a second step in the login response', () => {
    expect(needsSecondFactor({ mfa_required: true, mfa_token: 'x' })).toBe(true);
    expect(needsSecondFactor({ mfa_enrol_required: true })).toBe(true);
    expect(needsSecondFactor({ token: 't' })).toBe(false);
    expect(needsSecondFactor(null)).toBe(false);
  });

  it('tidies typed codes', () => {
    expect(cleanCode(' 123 456 ')).toBe('123456');
    expect(cleanCode('abcde-fghij')).toBe('abcde-fghij');
    expect(codeError('')).toBeTruthy();
    expect(codeError('123456')).toBeNull();
    expect(recoveryText(['a', 'b'])).toBe('a\nb');
    expect(recoveryText(null)).toBe('');
  });

  it('describes status honestly', () => {
    expect(statusLine({ enabled: true, recovery_codes_remaining: 1 })).toBe('On. 1 recovery code left.');
    expect(statusLine({ enabled: true, recovery_codes_remaining: 4 })).toMatch(/4 recovery codes/);
    expect(statusLine({ enabled: false, enrolment_pending: true })).toMatch(/not active/);
    expect(statusLine({ enabled: false, required_by_policy: true })).toMatch(/Required/);
    expect(statusLine({ enabled: true, locked: true })).toMatch(/Locked/);
    expect(statusLine({ enabled: false })).toBe('Off.');
  });

  it('edits the policy list and explains it', () => {
    expect(toggleRole([], 'write')).toEqual(['write']);
    expect(toggleRole(['write'], 'admin')).toEqual(['admin', 'write']);
    expect(toggleRole(['admin', 'write'], 'admin')).toEqual(['write']);
    expect(policyNote([])).toMatch(/Off/);
    expect(policyNote(['admin'])).toMatch(/nobody is locked out/);
  });

  it('describes a passkey attestation without overstating it', () => {
    const line = attestationLine({ algorithm: 'RS256', attestation_label: 'attestation signature valid (chain not validated)' });
    expect(line).toBe('RS256 · attestation signature valid (chain not validated)');
    expect(attestationLine({})).toMatch(/ES256 · attestation: unknown/);
    expect(ATTESTATION_POLICY_NOTE).toMatch(/not validated to a vendor root/);
  });

  it('turns an svg into an image source', () => {
    expect(svgSrc('')).toBe('');
    expect(svgSrc('<svg/>')).toMatch(/^data:image\/svg\+xml/);
  });
});

describe('second step of sign-in', () => {
  const err = (status, message = 'x') => Object.assign(new Error(message), { status });

  it('retries a wrong code, then signs in', async () => {
    const verify = vi.fn().mockRejectedValueOnce(err(401)).mockResolvedValueOnce({ token: 't' });
    const askForm = vi.fn().mockResolvedValue({ code: '123 456' });
    const out = await completeSecondFactor({ mfa_required: true, mfa_token: 'm' }, { verify }, { askForm, notice: vi.fn() });
    expect(out).toEqual({ token: 't' });
    expect(verify).toHaveBeenNthCalledWith(1, 'm', '123456');
    expect(askForm.mock.calls[1][0].message).toMatch(/not accepted/);
  });

  it('stops at a lockout and on cancel', async () => {
    const verify = vi.fn().mockRejectedValue(err(429, 'locked'));
    const ui = { askForm: vi.fn().mockResolvedValue({ code: '1' }), notice: vi.fn() };
    await expect(completeSecondFactor({ mfa_required: true }, { verify }, ui)).rejects.toMatchObject({ mfaMessage: 'locked' });
    expect(verify).toHaveBeenCalledTimes(1);
    const cancel = { askForm: vi.fn().mockResolvedValue(null), notice: vi.fn() };
    await expect(completeSecondFactor({ mfa_required: true }, { verify }, cancel)).rejects.toMatchObject({ mfaMessage: 'Sign-in cancelled.' });
  });

  it('gives up after five wrong codes', async () => {
    const verify = vi.fn().mockRejectedValue(err(401));
    const ui = { askForm: vi.fn().mockResolvedValue({ code: '1' }), notice: vi.fn() };
    await expect(completeSecondFactor({ mfa_required: true }, { verify }, ui)).rejects.toThrow(/Sign in again/);
    expect(verify).toHaveBeenCalledTimes(5);
  });

  it('enrols at sign-in and shows the recovery codes once', async () => {
    const steps = {
      enrolBegin: vi.fn().mockResolvedValue({ secret: 'ABCD', otpauth_uri: 'otpauth://x' }),
      enrolConfirm: vi.fn().mockResolvedValue({ token: 't', recovery_codes: ['aaaaa-bbbbb'] }),
    };
    const ui = { askForm: vi.fn().mockResolvedValue({ code: '654321' }), notice: vi.fn() };
    const out = await completeSecondFactor({ mfa_enrol_required: true, mfa_token: 'm' }, steps, ui);
    expect(out.token).toBe('t');
    expect(steps.enrolBegin).toHaveBeenCalledWith('m');
    expect(ui.askForm.mock.calls[0][0].message).toContain('ABCD');
    expect(ui.notice.mock.calls[0][0].message).toContain('aaaaa-bbbbb');
  });

  it('shows a cancelled or locked sign-in as its own message', () => {
    expect(loginErrorMessage(Object.assign(new Error('x'), { mfaMessage: 'Sign-in cancelled.' }))).toBe('Sign-in cancelled.');
  });
});

describe('passkeys (fake browser, not verified on hardware)', () => {
  it('round-trips base64url', () => {
    const bytes = Uint8Array.from([0, 250, 251, 252, 253, 254, 255, 62, 63]);
    const s = bytesToB64url(bytes);
    expect(s).not.toMatch(/[+/=]/);
    expect(Array.from(b64urlToBytes(s))).toEqual(Array.from(bytes));
    expect(bytesToB64url(bytes.buffer)).toBe(s);
  });

  it('converts server options to browser options', () => {
    const c = creationOptions({ challenge: 'AQID', user: { id: 'BAUG', name: 'a' }, excludeCredentials: [{ type: 'public-key', id: 'BwgJ' }] });
    expect(Array.from(c.challenge)).toEqual([1, 2, 3]);
    expect(Array.from(c.user.id)).toEqual([4, 5, 6]);
    expect(Array.from(c.excludeCredentials[0].id)).toEqual([7, 8, 9]);
    const r = requestOptions({ challenge: 'AQID', allowCredentials: [{ type: 'public-key', id: 'BwgJ' }] });
    expect(Array.from(r.allowCredentials[0].id)).toEqual([7, 8, 9]);
    expect(requestOptions({ challenge: 'AQID' }).allowCredentials).toEqual([]);
  });

  it('registers and signs in through injected credentials', async () => {
    const buf = (...n) => Uint8Array.from(n).buffer;
    const post = vi.fn(async (path) => {
      if (path === 'webauthn/register/begin') return { challenge_id: 'cid', public_key: { challenge: 'AQID', user: { id: 'BAUG' } } };
      if (path === 'webauthn/assert/begin') return { challenge_id: 'aid', public_key: { challenge: 'AQID', allowCredentials: [] } };
      return { ok: path };
    });
    const credentials = {
      create: vi.fn(async () => ({ response: { clientDataJSON: buf(1), attestationObject: buf(2) } })),
      get: vi.fn(async () => ({ rawId: buf(9), response: { clientDataJSON: buf(1), authenticatorData: buf(2), signature: buf(3) } })),
    };
    await addPasskey(post, credentials, '123456', 'Key');
    expect(post).toHaveBeenLastCalledWith('webauthn/register/finish', { challenge_id: 'cid', name: 'Key', clientDataJSON: 'AQ', attestationObject: 'Ag' });
    await passkeySignIn(post, credentials, 'tok');
    expect(post).toHaveBeenLastCalledWith('webauthn/assert/finish', {
      mfa_token: 'tok', challenge_id: 'aid', id: 'CQ', clientDataJSON: 'AQ', authenticatorData: 'Ag', signature: 'Aw',
    });
  });

  it('tries a passkey first when the account has one, and falls back to a code', async () => {
    const steps = { passkey: vi.fn().mockResolvedValue({ token: 'p' }), verify: vi.fn().mockResolvedValue({ token: 'c' }) };
    const ui = { askForm: vi.fn().mockResolvedValue({ code: '123456' }), notice: vi.fn() };
    const data = { mfa_required: true, mfa_token: 'm', methods: ['totp', 'webauthn'] };
    expect((await completeSecondFactor(data, steps, ui)).token).toBe('p');
    expect(ui.askForm).not.toHaveBeenCalled();
    steps.passkey.mockRejectedValue(Object.assign(new Error('cancelled'), { name: 'NotAllowedError' }));
    expect((await completeSecondFactor(data, steps, ui)).token).toBe('c');
    steps.passkey.mockRejectedValue(Object.assign(new Error('locked'), { status: 429 }));
    await expect(completeSecondFactor(data, steps, ui)).rejects.toThrow('locked');
    // no passkey method: straight to the code form
    steps.passkey.mockClear();
    await completeSecondFactor({ mfa_required: true, mfa_token: 'm', methods: ['totp'] }, steps, ui);
    expect(steps.passkey).not.toHaveBeenCalled();
  });
});

describe('mfa api', () => {
  it('has no mfa call on api that the destructive guard would flag', () => {
    expect(Object.keys(api).filter((k) => /^mfa/.test(k) && /delete|destroy|remove|reboot|purge/i.test(k))).toEqual([]);
    expect(typeof destructiveApi.mfaReset).toBe('function');
    expect(api.mfaReset).toBeUndefined();
    expect(typeof destructiveApi.mfaRemovePasskey).toBe('function');
    expect(api.mfaRemovePasskey).toBeUndefined();
  });

  it('keeps the reset behind the confirmation door and the page wired in', () => {
    const box = readFileSync(new URL('../MfaBox.jsx', import.meta.url), 'utf8');
    expect(box).not.toMatch(/destructiveApi/);
    expect(box).toMatch(/confirmDestroy/);
    expect(readFileSync(new URL('../pages.jsx', import.meta.url), 'utf8')).toMatch(/<MfaBox /);
  });
});
