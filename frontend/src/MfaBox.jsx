import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { useIsAdmin } from './roles.js';
import {
  ATTESTATION_POLICY_NOTE, MFA_SCOPE, ROLE_CHOICES, WEBAUTHN_NOTE, attestationLine, cleanCode, codeError, passkeysSupported, policyNote, recoveryText, statusLine, svgSrc, toggleRole,
} from './mfa.js';

const askCode = (title, message) =>
  askForm({ title, message, confirmLabel: 'Confirm', fields: [{ name: 'code', label: 'Code', validate: codeError }] });

function download(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

/** Settings > Security: your own second factor, and (admin) the policy and other users' MFA. */
export function MfaBox({ onToast }) {
  const admin = useIsAdmin();
  const [status, setStatus] = useState(null);
  const [setup, setSetup] = useState(null); // { secret, otpauth_uri, qr_svg }
  const [codes, setCodes] = useState(null); // recovery codes, shown once
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [policy, setPolicy] = useState(null);
  const [requireAtt, setRequireAtt] = useState(false);
  const [passkeys, setPasskeys] = useState(null); // { configured, credentials }
  const [users, setUsers] = useState([]);
  const toast = (m, bad) => onToast?.(m, bad);

  const load = useCallback(async () => {
    try {
      setStatus(await api.mfaStatus());
    } catch (e) {
      setStatus({ error: e.status === 403 ? 'Two-step verification belongs to console accounts; this session is an API key.' : e.message });
    }
    try {
      setPasskeys(await api.mfaPasskeys());
    } catch {
      setPasskeys(null);
    }
    if (admin) {
      try {
        const p = (await api.mfaPolicy()).policy;
        setPolicy(p?.require_roles || []);
        setRequireAtt(!!p?.require_attestation);
        setUsers((await api.mfaUsers()).users || []);
      } catch (e) {
        toast(e.message || String(e), true);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [admin]);
  useEffect(() => {
    load();
  }, [load]);

  const run = async (fn) => {
    setBusy(true);
    try {
      await fn();
    } catch (e) {
      toast(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const begin = () => run(async () => setSetup(await api.mfaBegin()));
  const confirm = () =>
    run(async () => {
      const out = await api.mfaConfirm(cleanCode(code));
      setSetup(null);
      setCode('');
      setCodes(out.recovery_codes);
      await load();
    });
  const turnOff = () =>
    run(async () => {
      const f = await askCode('Turn off two-step verification', 'Enter a current code (or a recovery code) to confirm.');
      if (!f) return;
      await api.mfaTurnOff(cleanCode(f.code));
      toast('Two-step verification is off.');
      await load();
    });
  const regenerate = () =>
    run(async () => {
      const f = await askCode('New recovery codes', 'Enter a current code. The old recovery codes stop working.');
      if (!f) return;
      setCodes((await api.mfaRegenerate(cleanCode(f.code))).recovery_codes);
      await load();
    });
  const addKey = () =>
    run(async () => {
      const f = await askForm({
        title: 'Add a passkey',
        message: 'Enter a current authenticator code (or a recovery code), then follow your browser prompt. Not verified on hardware.',
        confirmLabel: 'Continue',
        fields: [
          { name: 'code', label: 'Code', validate: codeError },
          { name: 'name', label: 'Name for this key', validate: () => null },
        ],
      });
      if (!f) return;
      await api.mfaAddPasskey(cleanCode(f.code), String(f.name || '').trim() || 'Passkey');
      toast('Passkey added.');
      await load();
    });
  const removeKey = (k) =>
    run(async () => {
      const f = await askCode(`Remove passkey "${k.name}"`, 'Enter a current code (or a recovery code) to confirm.');
      if (!f) return;
      await confirmDestroy(
        { title: `Remove passkey "${k.name}"?`, message: 'It can no longer be used to sign in. You can register it again.', confirmLabel: 'Remove passkey' },
        async (d) => {
          await d.mfaRemovePasskey(k.id, cleanCode(f.code));
          toast('Passkey removed.');
        },
      );
      await load();
    });
  const savePolicy = () =>
    run(async () => {
      await api.mfaSetPolicy(policy, requireAtt);
      toast('MFA policy saved.');
      await load();
    });
  const reset = (user) =>
    run(async () => {
      const preview = await api.mfaResetPreview(user);
      const f = await askForm({
        title: `Reset MFA for ${user}?`,
        message: `This removes ${user}'s authenticator and recovery codes${preview.had_mfa_enabled ? '' : ' (their set-up was never confirmed)'}. Type their username to confirm. It is recorded in the audit log.`,
        confirmLabel: 'Reset MFA',
        fields: [{ name: 'name', label: 'Username', validate: (v) => (String(v).trim() === user ? null : `Type ${user}`) }],
      });
      if (!f) return;
      await confirmDestroy(
        { title: `Reset MFA for ${user}?`, message: 'They sign in with their password only until they set it up again.', confirmLabel: 'Reset MFA' },
        async (d) => {
          await d.mfaReset(user);
          toast(`MFA reset for ${user}.`);
        },
      );
      await load();
    });

  if (!status) return <div className="sbox"><div className="srow2"><small className="dim">Loading…</small></div></div>;
  return (
    <div className="sbox">
      <div className="srow2"><small>{MFA_SCOPE}</small></div>
      {status.error ? (
        <div className="srow2"><small>{status.error}</small></div>
      ) : (
        <div className="srow2">
          <div>
            <b>Authenticator app (TOTP)</b>
            <small>{statusLine(status)}</small>
          </div>
          <span className="r">
            {!status.enabled && !setup && <button type="button" className="btn sm" disabled={busy} onClick={begin}>Set up</button>}
            {status.enabled && <button type="button" className="btn sm" disabled={busy} onClick={regenerate}>New recovery codes</button>}{' '}
            {status.enabled && !status.required_by_policy && <button type="button" className="btn sm secondary" disabled={busy} onClick={turnOff}>Turn off</button>}
          </span>
        </div>
      )}
      {setup && (
        <div className="srow2" style={{ display: 'block' }}>
          <p><small>Scan this with an authenticator app, or enter the key by hand. It is shown once; nothing is active until you confirm a code.</small></p>
          {setup.qr_svg && <img alt="QR code for your authenticator app" width="180" height="180" src={svgSrc(setup.qr_svg)} />}
          <p>Key <span className="mono">{setup.secret}</span></p>
          <label>
            Code <input aria-label="Code from your authenticator app" inputMode="numeric" autoComplete="one-time-code" value={code} onChange={(e) => setCode(e.target.value)} />
          </label>{' '}
          <button type="button" className="btn sm" disabled={busy || !code.trim()} onClick={confirm}>Confirm</button>{' '}
          <button type="button" className="btn sm secondary" onClick={() => { setSetup(null); setCode(''); }}>Cancel</button>
        </div>
      )}
      {codes && (
        <div className="srow2" style={{ display: 'block' }}>
          <p><b>Recovery codes.</b> <small>Shown once. Each works one time. Store them offline.</small></p>
          <pre className="mono">{recoveryText(codes)}</pre>
          <button type="button" className="btn sm" onClick={() => download('veyron-recovery-codes.txt', `${recoveryText(codes)}\n`)}>Download</button>{' '}
          <button type="button" className="btn sm secondary" onClick={() => setCodes(null)}>I have saved them</button>
        </div>
      )}
      {passkeys && !status.error && (
        <>
          <div className="srow2">
            <div>
              <b>Passkeys and security keys (WebAuthn)</b>
              <small>
                {!status.enabled ? 'Turn on the authenticator app first: a passkey is added next to it.'
                  : !passkeys.configured ? 'Off: an admin has not configured the relying party (VEYRON_WEBAUTHN_RP_ID and VEYRON_WEBAUTHN_ORIGINS).'
                    : !passkeysSupported() ? 'This browser cannot use passkeys.'
                      : `${(passkeys.credentials || []).length} registered.`}
              </small>
            </div>
            <span className="r">
              {status.enabled && passkeys.configured && passkeysSupported() && <button type="button" className="btn sm" disabled={busy} onClick={addKey}>Add passkey</button>}
            </span>
          </div>
          {(passkeys.credentials || []).map((k) => (
            <div className="srow2" key={k.id}>
              <div>
                <b>{k.name}</b>
                <small>added {k.added_at ? k.added_at.slice(0, 10) : '?'}{k.last_used ? `, last used ${k.last_used.slice(0, 10)}` : ', never used'}</small>
                <small>{attestationLine(k)}</small>
              </div>
              <span className="r"><button type="button" className="btn sm secondary" disabled={busy} onClick={() => removeKey(k)}>Remove</button></span>
            </div>
          ))}
        </>
      )}
      <div className="srow2"><small>{WEBAUTHN_NOTE}</small></div>
      {admin && policy && (
        <>
          <div className="srow2" style={{ display: 'block' }}>
            <b>Require a second factor for</b>{' '}
            {ROLE_CHOICES.map((r) => (
              <label key={r} style={{ marginRight: 12 }}>
                <input type="checkbox" checked={policy.includes(r)} onChange={() => setPolicy(toggleRole(policy, r))} /> {r}
              </label>
            ))}
            <button type="button" className="btn sm" disabled={busy} onClick={savePolicy}>Save</button>
            <p><small>{policyNote(policy)}</small></p>
            <label>
              <input type="checkbox" checked={requireAtt} onChange={() => setRequireAtt(!requireAtt)} /> Require attestation when adding a passkey
            </label>
            <p><small>{ATTESTATION_POLICY_NOTE}</small></p>
          </div>
          {users.map((u) => (
            <div className="srow2" key={u.username}>
              <div>
                <b>{u.username}</b>
                <small>
                  {u.role} · {u.enabled ? `MFA on, ${u.recovery_codes_remaining} recovery codes` : u.enrolment_pending ? 'set-up pending' : 'no MFA'}{u.locked ? ' · locked' : ''}
                </small>
              </div>
              <span className="r">
                {(u.enabled || u.enrolment_pending) && <button type="button" className="btn sm secondary" disabled={busy} onClick={() => reset(u.username)}>Reset MFA</button>}
              </span>
            </div>
          ))}
        </>
      )}
    </div>
  );
}
