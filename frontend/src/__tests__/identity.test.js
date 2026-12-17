import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import {
  SSO_VERIFICATION, consumeSsoHash, jwtClaims, parseSsoHash, revokeAllBody, revokeAllPrompt, revokeScimPrompt,
  revokeSessionPrompt, revokeUserPrompt, rotateScimPrompt, scimBaseUrl, scimTokenSummary, sessionRow, ssoButtonLabel,
  ssoErrorMessage, ssoLoginUrl, takeSsoError,
} from '../identity.js';

const b64 = (o) => btoa(JSON.stringify(o)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const jwt = (claims) => `${b64({ alg: 'HS256' })}.${b64(claims)}.sig_nature-1`;

describe('single sign-on return', () => {
  it('reads only a well-formed token or error from the fragment', () => {
    const t = jwt({ sub: 'alice@example.com', role: 'write' });
    expect(parseSsoHash(`#sso_token=${t}`)).toEqual({ token: t });
    expect(parseSsoHash('#sso_error=no_role')).toEqual({ error: 'no_role' });
    expect(parseSsoHash('#sso_token=not-a-jwt&x=1')).toEqual({ error: 'unknown' });
    expect(parseSsoHash('#sso_error=<script>')).toEqual({ error: 'unknown' });
    expect(parseSsoHash('#/machines')).toBeNull();
    expect(parseSsoHash('')).toBeNull();
  });

  it('stores the token, then removes it from the address bar', () => {
    const t = jwt({ sub: 'alice@example.com', role: 'write' });
    const replaceState = vi.fn();
    const setToken = vi.fn();
    const setAuthUser = vi.fn();
    const loc = { hash: `#sso_token=${t}`, pathname: '/console/', search: '?a=1' };
    expect(consumeSsoHash({ location: loc, history: { replaceState }, setToken, setAuthUser })).toEqual({ token: t });
    expect(replaceState).toHaveBeenCalledWith(null, '', '/console/?a=1');
    expect(setToken).toHaveBeenCalledWith(t);
    expect(setAuthUser).toHaveBeenCalledWith({ username: 'alice@example.com', display_name: 'alice@example.com', role: 'write' });
  });

  it('keeps an error for the sign-in page and says it once', () => {
    const setToken = vi.fn();
    consumeSsoHash({ location: { hash: '#sso_error=user_disabled', pathname: '/console/', search: '' }, history: { replaceState: vi.fn() }, setToken, setAuthUser: vi.fn() });
    expect(setToken).not.toHaveBeenCalled();
    expect(takeSsoError()).toBe('This account has been disabled.');
    expect(takeSsoError()).toBe('');
    expect(consumeSsoHash({ location: { hash: '#other', pathname: '/', search: '' }, history: { replaceState: vi.fn() }, setToken, setAuthUser: vi.fn() })).toBeNull();
  });

  it('never echoes provider text and has a generic fallback', () => {
    expect(ssoErrorMessage('made_up_code')).toMatch(/Single sign-on failed/);
    expect(ssoErrorMessage('state_mismatch')).toMatch(/not started from this browser/);
  });

  it('builds the sign-in link from the server config', () => {
    expect(ssoButtonLabel({ provider_name: 'Okta' })).toBe('Sign in with Okta');
    expect(ssoButtonLabel(null)).toBe('Sign in with SSO');
    expect(ssoLoginUrl({ login_url: '/api/v1/auth/sso/login' })).toBe('/api/v1/auth/sso/login?return=%2Fconsole%2F');
    expect(jwtClaims('garbage')).toEqual({});
    expect(SSO_VERIFICATION).toMatch(/Not verified against a real identity provider/);
  });
});

describe('sessions and SCIM wording', () => {
  const s = { id: 'a'.repeat(32), user: 'bob', role: 'admin', source: 'sso', issued_at: '2026-06-01T10:00:00Z', expires_at: '2026-06-02T10:00:00Z', ip: '10.1.2.3', user_agent: 'Firefox' };

  it('shows who, how and from where, never a token', () => {
    const row = sessionRow(s);
    expect(row).toMatchObject({ id: s.id, user: 'bob', via: 'SSO', from: '10.1.2.3', agent: 'Firefox' });
    expect(JSON.stringify(row)).not.toMatch(/token/i);
    expect(sessionRow({ ...s, source: 'password', ip: '' })).toMatchObject({ via: 'Password', from: 'unknown' });
  });

  it('asks before signing people out and counts them', () => {
    expect(revokeSessionPrompt(sessionRow(s)).message).toMatch(/bob/);
    expect(revokeUserPrompt('bob', 2).message).toMatch(/All 2 sessions/);
    expect(revokeUserPrompt('bob', 1).message).toMatch(/All 1 session /);
    const plan = { would_revoke: 3, plan_hash: 'abc123' };
    expect(revokeAllPrompt(plan).title).toBe('Sign out all 3 sessions?');
    expect(revokeAllPrompt(plan).message).toMatch(/including you/);
    expect(revokeAllBody(plan)).toEqual({ confirm: 'abc123' });
  });

  it('describes the SCIM token without ever holding it', () => {
    expect(scimTokenSummary({ configured: false })).toMatch(/No SCIM token/);
    expect(scimTokenSummary({ configured: true, token: { id: 'ab12cd34', created_at: '2026-06-01T00:00:00Z', created_by: 'root' } })).toMatch(/ab12cd34.*cannot be shown again/);
    expect(scimBaseUrl('https://veyron.example')).toBe('https://veyron.example/scim/v2');
    expect(rotateScimPrompt({ configured: false })).toBeNull();
    expect(rotateScimPrompt({ configured: true }).message).toMatch(/stops working at once/);
    expect(revokeScimPrompt().title).toMatch(/Revoke/);
  });
});

describe('API surface', () => {
  it('keeps every revoke behind the confirmation dialog', () => {
    for (const name of ['revokeSession', 'revokeUserSessions', 'revokeAllSessions', 'revokeScimToken']) {
      expect(destructiveApi[name]).toBeTypeOf('function');
      expect(api[name]).toBeUndefined();
    }
    for (const name of ['ssoConfig', 'listSessions', 'planRevokeAllSessions', 'scimTokenStatus', 'rotateScimToken', 'identityDirectory']) {
      expect(api[name]).toBeTypeOf('function');
    }
  });

  it('does not keep tokens or secrets in the browser from these screens', () => {
    for (const f of ['../IdentityBox.jsx', '../SsoButton.jsx']) {
      const src = readFileSync(new URL(f, import.meta.url), 'utf8');
      expect(src).not.toMatch(/localStorage|sessionStorage|client_secret|console\./);
    }
    const id = readFileSync(new URL('../identity.js', import.meta.url), 'utf8');
    expect(id).not.toMatch(/client_secret/);
  });
});
