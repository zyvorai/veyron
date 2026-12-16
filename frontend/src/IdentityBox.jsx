import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askConfirm } from './dialogCore.js';
import { notice } from './Dialogs.jsx';
import { confirmDestroy } from './destructive.js';
import { useIsAdmin } from './roles.js';
import {
  SSO_VERIFICATION, rotateScimPrompt, revokeAllBody, revokeAllPrompt, revokeScimPrompt, revokeSessionPrompt,
  revokeUserPrompt, scimBaseUrl, scimTokenSummary, sessionRow,
} from './identity.js';

const origin = () => (typeof window === 'undefined' ? '' : window.location.origin);

/** Sessions, SCIM token and directory (Settings, admin only). */
export function IdentityBox({ onToast }) {
  const admin = useIsAdmin();
  const [state, setState] = useState({ sessions: null, token: null, directory: null, sso: null, err: '' });
  const [busy, setBusy] = useState(false);
  const toast = (m, bad) => onToast?.(m, bad);

  const load = useCallback(async () => {
    try {
      const [sessions, token, directory, sso] = await Promise.all([
        api.listSessions(), api.scimTokenStatus(), api.identityDirectory(), api.ssoConfig().catch(() => null),
      ]);
      setState({ sessions, token, directory, sso, err: '' });
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e) }));
    }
  }, []);
  useEffect(() => {
    if (admin) load();
  }, [admin, load]);

  if (!admin) {
    return <div className="sbox"><div className="srow2"><small className="dim">Only an admin can manage sessions and SCIM provisioning.</small></div></div>;
  }

  const run = async (fn, done) => {
    setBusy(true);
    try {
      const r = await fn();
      if (done) toast(done(r));
      await load();
    } catch (e) {
      toast(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const revokeOne = (row) =>
    confirmDestroy(revokeSessionPrompt(row), (d) => run(() => d.revokeSession(row.id), () => `Signed out ${row.user}.`));
  const revokeUser = (user, count) =>
    confirmDestroy(revokeUserPrompt(user, count), (d) => run(() => d.revokeUserSessions(user), (r) => `Ended ${r.revoked} session(s) of ${user}.`));
  const revokeAll = async () => {
    setBusy(true);
    let plan;
    try {
      plan = await api.planRevokeAllSessions();
    } catch (e) {
      toast(e.message || String(e), true);
      return;
    } finally {
      setBusy(false);
    }
    await confirmDestroy(revokeAllPrompt(plan), (d) => run(() => d.revokeAllSessions(revokeAllBody(plan)), (r) => `Ended ${r.revoked} session(s).`));
  };

  const rotate = async () => {
    const prompt = rotateScimPrompt(state.token);
    if (prompt && (await askConfirm({ ...prompt, danger: true })) !== true) return;
    setBusy(true);
    try {
      const r = await api.rotateScimToken();
      await notice({
        title: 'SCIM token',
        message: `Copy this token now. It is stored hashed and is not shown again.\n\n${r.token}\n\nSCIM base URL: ${scimBaseUrl(origin())}`,
      });
      await load();
    } catch (e) {
      toast(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const rows = (state.sessions?.active || []).map(sessionRow);
  const dir = state.directory;
  const users = [...new Set(rows.map((r) => r.user))];

  return (
    <div className="sbox">
      {state.err && <div className="srow2"><small className="dim">{state.err}</small></div>}
      <div className="srow2">
        <div>
          <b>Single sign-on</b>
          <small>{state.sso?.enabled ? `On: ${state.sso.provider_name}. Unmatched groups get ${state.sso.default_role || 'no access'}. ${SSO_VERIFICATION}` : 'Off. Set VEYRON_OIDC_* (including VEYRON_OIDC_REDIRECT_URIS) to turn it on; see docs/identity.md.'}</small>
        </div>
      </div>
      <div className="srow2">
        <div>
          <b>Active sessions ({rows.length})</b>
          <small>Who is signed in to Veyron, since when and from where. Tokens are never shown.</small>
        </div>
        <div className="r">
          <button type="button" className="btn sm warn" disabled={busy || !rows.length} onClick={revokeAll}>Sign out everyone</button>
        </div>
      </div>
      {rows.map((r) => (
        <div className="srow2" key={r.id}>
          <div>
            <b>{r.user}</b> <small>{r.role} · {r.via}</small>
            <small>Since {r.since} · expires {r.expires} · from {r.from}{r.agent ? ` · ${r.agent}` : ''}</small>
          </div>
          <div className="r" style={{ display: 'flex', gap: 6 }}>
            <button type="button" className="btn sm secondary" disabled={busy} onClick={() => revokeOne(r)}>Sign out</button>
            <button type="button" className="btn sm secondary" disabled={busy} onClick={() => revokeUser(r.user, rows.filter((x) => x.user === r.user).length)}>All of {users.length > 1 ? 'theirs' : 'them'}</button>
          </div>
        </div>
      ))}
      <div className="srow2">
        <div>
          <b>SCIM provisioning</b>
          <small>{scimTokenSummary(state.token)}</small>
          <small>Base URL {scimBaseUrl(origin())}. {dir ? `${dir.users.length} user(s), ${dir.groups.length} group(s) provisioned.` : ''} Disabling a user in your identity provider disables the account here and ends their sessions.</small>
        </div>
        <div className="r" style={{ display: 'flex', gap: 6 }}>
          <button type="button" className="btn sm secondary" disabled={busy} onClick={rotate}>{state.token?.configured ? 'Rotate token' : 'Create token'}</button>
          {state.token?.configured && (
            <button type="button" className="btn sm warn" disabled={busy} onClick={() => confirmDestroy(revokeScimPrompt(), (d) => run(() => d.revokeScimToken(), () => 'SCIM token revoked.'))}>Revoke</button>
          )}
        </div>
      </div>
      {(dir?.users || []).map((u) => (
        <div className="srow2" key={u.id}>
          <div>
            <b>{u.display_name || u.user_name}</b> <small>{u.active ? 'active' : 'disabled'}</small>
            <small>{u.user_name}{u.groups.length ? ` · groups: ${u.groups.join(', ')}` : ''}{u.role_from_groups ? ` · role from groups: ${u.role_from_groups}` : ''}</small>
          </div>
        </div>
      ))}
    </div>
  );
}
