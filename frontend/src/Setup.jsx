import { applyTheme, readThemePref } from './theme.js';
import { useCallback, useEffect, useState } from 'react';
import { ArrowRight, ArrowLeft, Check, AlertTriangle, XCircle, RefreshCw } from 'lucide-react';
import { VeyronMark } from './VeyronMark.jsx';
import { setupApi } from './api.js';
import { plain } from './glossary.js';
import {
  STEPS, resumeIndex, nextIndex, prevIndex, canGoBack, canSkip, progressPercent, checksBlock,
  adminErrors, passwordStrength, formatCode, codeLooksComplete, BACKUP_CHOICES, testTone,
} from './setupWizard.js';
import './setup.css';

const TOKEN_KEY = 'veyron_setup_token';
const readToken = () => {
  try {
    return sessionStorage.getItem(TOKEN_KEY) || '';
  } catch {
    return '';
  }
};
const writeToken = (t) => {
  try {
    if (t) sessionStorage.setItem(TOKEN_KEY, t);
    else sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    /* ignore */
  }
};

const ICON = { ok: Check, warn: AlertTriangle, fail: XCircle };

function Field({ label, error, children, hint }) {
  return (
    <label className="sw-field">
      <span className="sw-label">{label}</span>
      {children}
      {hint && !error && <span className="sw-hint">{hint}</span>}
      {error && <span className="sw-error" role="alert">{error}</span>}
    </label>
  );
}

/** First-run wizard. `onFinished(hash)` is called once setup is closed (or was never needed). */
export function SetupWizard({ onFinished }) {
  const [status, setStatus] = useState(null);
  const [token, setToken] = useState(readToken);
  const [idx, setIdx] = useState(0);
  const [progress, setProgress] = useState({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [code, setCode] = useState('');
  const [org, setOrg] = useState('');
  const [admin, setAdmin] = useState({ username: 'admin', password: '', confirm: '' });
  const [showErrors, setShowErrors] = useState(false);
  const [backup, setBackup] = useState({ destination: 'none', path: '/var/lib/veyron/backups', server: '', export: '', endpoint: '', bucket: '', region: '', access_key: '', secret_key: '' });
  const [test, setTest] = useState(null);

  useEffect(() => {
    applyTheme(readThemePref());
  }, []);

  const refresh = useCallback(async () => {
    try {
      const s = await setupApi.status();
      if (s.completed) {
        writeToken('');
        onFinished('');
        return null;
      }
      setStatus(s);
      setProgress(s.progress || {});
      return s;
    } catch {
      setError('Could not reach Veyron. Check that the server is on and try again.');
      return null;
    }
  }, [onFinished]);

  useEffect(() => {
    refresh().then((s) => {
      if (s && readToken()) setIdx(resumeIndex(s.step));
    });
  }, [refresh]);

  const step = STEPS[idx];

  const guarded = async (fn) => {
    setBusy(true);
    setError('');
    try {
      return await fn();
    } catch (e) {
      if (e.status === 401 && /code/i.test(e.message || '') && token) {
        writeToken('');
        setToken('');
        setIdx(0);
      }
      setError(e.network ? 'Could not reach Veyron. Check your connection and try again.' : e.message || 'Something went wrong.');
      return undefined;
    } finally {
      setBusy(false);
    }
  };

  const go = (n) => {
    setError('');
    setIdx(n);
  };
  const next = (p = progress) => go(nextIndex(idx, p));

  const verify = () =>
    guarded(async () => {
      const r = await setupApi.verify(code);
      writeToken(r.token);
      setToken(r.token);
      const s = await refresh();
      go(s?.progress?.organization ? resumeIndex(s.step) : 1);
    });

  const saveOrg = (skip) =>
    guarded(async () => {
      await setupApi.organization(token, skip ? { skip: true } : { name: org });
      const p = { ...progress, organization: true };
      setProgress(p);
      next(p);
    });

  const createAdmin = () => {
    setShowErrors(true);
    if (Object.keys(adminErrors(admin)).length) return undefined;
    return guarded(async () => {
      await setupApi.admin(token, admin);
      const p = { ...progress, admin: true };
      setProgress(p);
      next(p);
    });
  };

  const runTest = () =>
    guarded(async () => {
      setTest(null);
      setTest(await setupApi.backupTest(token, backup));
    });

  const saveBackup = (skip) =>
    guarded(async () => {
      const body = skip ? { destination: 'none' } : backup;
      const r = await setupApi.backup(token, body);
      setTest(r.test);
      const p = { ...progress, backup: true };
      setProgress(p);
      next(p);
    });

  const finish = (hash) =>
    guarded(async () => {
      await setupApi.complete(token);
      writeToken('');
      onFinished(hash || '');
    });

  const errs = showErrors ? adminErrors(admin) : {};
  const strength = passwordStrength(admin.password);
  const set = (k) => (e) => setBackup((b) => ({ ...b, [k]: e.target.value }));
  const checks = status?.checks || [];

  const footer = (primary, { onSkip, skipLabel = 'Skip for now', disabled } = {}) => (
    <div className="sw-actions">
      {canGoBack(idx, progress) && (
        <button type="button" className="sw-btn ghost" onClick={() => go(prevIndex(idx, progress))} disabled={busy}>
          <ArrowLeft size={16} /> Back
        </button>
      )}
      <span className="sw-spacer" />
      {canSkip(idx) && onSkip && (
        <button type="button" className="sw-btn ghost" onClick={onSkip} disabled={busy}>
          {skipLabel}
        </button>
      )}
      {primary && (
        <button type="button" className="sw-btn primary" onClick={primary.onClick} disabled={busy || disabled}>
          {busy ? <RefreshCw size={16} className="spin" /> : null}
          {primary.label} {!busy && <ArrowRight size={16} />}
        </button>
      )}
    </div>
  );

  return (
    <main className="sw-shell" aria-label="Veyron setup">
      <div className="sw-card">
        <div className="sw-top">
          <div className="sw-brand"><VeyronMark size={28} title="" /><span>Veyron</span></div>
          <p className="sw-eyebrow">Veyron setup</p>
          <ol className="sw-steps" aria-label="Setup steps">
            {STEPS.map((s, i) => (
              <li key={s.id} className={i === idx ? 'now' : i < idx ? 'past' : ''} aria-current={i === idx ? 'step' : undefined}>
                <span className="sw-dot">{i < idx ? <Check size={12} /> : i + 1}</span>
                <span className="sw-step-name">{s.title}</span>
              </li>
            ))}
          </ol>
          <div className="sw-bar" role="progressbar" aria-valuenow={progressPercent(idx)} aria-valuemin={0} aria-valuemax={100}>
            <i style={{ width: `${progressPercent(idx)}%` }} />
          </div>
        </div>

        {step.id === 'welcome' && (
          <section>
            <h1>Let&rsquo;s get Veyron ready.</h1>
            <p className="sw-lede">
              This takes about five minutes. First, enter the setup code that appeared on the screen when Veyron was installed.
              It proves you own this server.
            </p>
            <Field label="Setup code" hint="Looks like 4F7K-92QD. Capital letters and the dash do not matter.">
              <input
                className="sw-input code"
                value={code}
                onChange={(e) => setCode(formatCode(e.target.value))}
                onKeyDown={(e) => e.key === 'Enter' && codeLooksComplete(code) && verify()}
                placeholder="XXXX-XXXX"
                autoComplete="off"
                autoCapitalize="characters"
                spellCheck={false}
                autoFocus
                disabled={status?.locked_seconds > 0}
              />
            </Field>
            {status?.locked_seconds > 0 && (
              <p className="sw-error">Too many wrong codes. Wait about {Math.ceil(status.locked_seconds / 60)} minute(s), then reload this page.</p>
            )}
            {footer({ label: 'Continue', onClick: verify }, { disabled: !codeLooksComplete(code) || status?.locked_seconds > 0 })}
          </section>
        )}

        {step.id === 'check' && (
          <section>
            <h1>Check this server.</h1>
            <p className="sw-lede">Veyron is looking at the server it is running on.</p>
            <ul className="sw-checks">
              {checks.map((c) => {
                const Icon = ICON[c.status] || AlertTriangle;
                return (
                  <li key={c.id} className={`sw-check ${c.status}`}>
                    <span className="sw-check-ico"><Icon size={20} /></span>
                    <div>
                      <b>{plain(c.title)}</b>
                      <p>{plain(c.plain_english)}</p>
                    </div>
                  </li>
                );
              })}
              {checks.length === 0 && <li className="sw-hint">Checking&hellip;</li>}
            </ul>
            <button type="button" className="sw-link" onClick={refresh}>Check again</button>
            {checksBlock(checks) && <p className="sw-error">Something needs attention before you continue. Fix it, then check again.</p>}
            {footer({ label: 'Continue', onClick: () => next() }, { disabled: checksBlock(checks) })}
          </section>
        )}

        {step.id === 'organization' && (
          <section>
            <h1>What is your organisation called?</h1>
            <p className="sw-lede">Shown at the top of the console and on reports. You can change it later.</p>
            <Field label="Organisation name">
              <input className="sw-input" value={org} onChange={(e) => setOrg(e.target.value)} placeholder="Acme Ltd" maxLength={80} autoFocus />
            </Field>
            {footer({ label: 'Continue', onClick: () => saveOrg(false) }, { onSkip: () => saveOrg(true), disabled: !org.trim() })}
          </section>
        )}

        {step.id === 'admin' && (
          <section>
            <h1>Create the administrator.</h1>
            <p className="sw-lede">This person can change everything. Choose a password you do not use anywhere else.</p>
            <Field label="Username" error={errs.username}>
              <input className="sw-input" value={admin.username} onChange={(e) => setAdmin({ ...admin, username: e.target.value })} autoComplete="username" />
            </Field>
            <Field label="Password" error={errs.password} hint="At least 8 characters. A few words together make a strong password.">
              <input className="sw-input" type="password" value={admin.password} onChange={(e) => setAdmin({ ...admin, password: e.target.value })} autoComplete="new-password" />
            </Field>
            {admin.password && (
              <div className={`sw-meter s${strength.score}`} aria-live="polite"><i /><i /><i /><i /><span>{strength.label}</span></div>
            )}
            <Field label="Type the password again" error={errs.confirm}>
              <input className="sw-input" type="password" value={admin.confirm} onChange={(e) => setAdmin({ ...admin, confirm: e.target.value })} autoComplete="new-password" />
            </Field>
            {footer({ label: 'Create account', onClick: createAdmin })}
          </section>
        )}

        {step.id === 'backup' && (
          <section>
            <h1>Where should backups go?</h1>
            <p className="sw-lede">A backup is a copy of your machines kept somewhere safe. Pick a place, then press Test.</p>
            <div className="sw-choices" role="radiogroup" aria-label="Backup destination">
              {BACKUP_CHOICES.map((c) => (
                <button
                  key={c.id}
                  type="button"
                  role="radio"
                  aria-checked={backup.destination === c.id}
                  className={`sw-choice${backup.destination === c.id ? ' on' : ''}`}
                  onClick={() => { setBackup({ ...backup, destination: c.id }); setTest(null); }}
                >
                  <b>{c.label}</b>
                  <span>{c.hint}</span>
                </button>
              ))}
            </div>
            {backup.destination === 'disk' && (
              <Field label="Folder on this server"><input className="sw-input" value={backup.path} onChange={set('path')} /></Field>
            )}
            {backup.destination === 'nfs' && (
              <>
                <Field label="Storage server"><input className="sw-input" value={backup.server} onChange={set('server')} placeholder="nas.example.com" /></Field>
                <Field label="Shared folder"><input className="sw-input" value={backup.export} onChange={set('export')} placeholder="/exports/backups" /></Field>
              </>
            )}
            {backup.destination === 's3' && (
              <>
                <Field label="Bucket name"><input className="sw-input" value={backup.bucket} onChange={set('bucket')} /></Field>
                <Field label="Region" hint="For example eu-west-1. Leave empty for us-east-1."><input className="sw-input" value={backup.region} onChange={set('region')} /></Field>
                <Field label="Address" hint="Leave empty for Amazon. For other providers, paste their https:// address."><input className="sw-input" value={backup.endpoint} onChange={set('endpoint')} /></Field>
                <Field label="Access key"><input className="sw-input" value={backup.access_key} onChange={set('access_key')} autoComplete="off" /></Field>
                <Field label="Secret key"><input className="sw-input" type="password" value={backup.secret_key} onChange={set('secret_key')} autoComplete="off" /></Field>
              </>
            )}
            {backup.destination !== 'none' && (
              <div className="sw-test">
                <button type="button" className="sw-btn ghost" onClick={runTest} disabled={busy}>Test this destination</button>
                {test && (
                  <p className={`sw-result ${testTone(test.status)}`} role="status">{plain(test.message)}</p>
                )}
              </div>
            )}
            {footer(
              { label: backup.destination === 'none' ? 'Continue without backups' : 'Save and continue', onClick: () => saveBackup(false) },
              { onSkip: () => saveBackup(true), skipLabel: 'Skip for now' },
            )}
          </section>
        )}

        {step.id === 'image' && (
          <section>
            <h1>Add your first operating system.</h1>
            <p className="sw-lede">
              Machines start from an operating system image, such as Ubuntu or Windows. Veyron has a catalog of ready-made ones and
              also lets you upload your own.
            </p>
            <button type="button" className="sw-link" onClick={() => finish('#/images')} disabled={busy}>
              Finish setup and open the image catalog
            </button>
            {footer({ label: 'Continue', onClick: () => next() }, { onSkip: () => next(), skipLabel: 'I will do this later' })}
          </section>
        )}

        {step.id === 'machine' && (
          <section>
            <h1>Create your first machine.</h1>
            <p className="sw-lede">
              A machine is a computer that lives inside this server. Once setup is finished you can create one in a few clicks.
            </p>
            <button type="button" className="sw-link" onClick={() => finish('#/vms')} disabled={busy}>
              Finish setup and go to Machines
            </button>
            {footer({ label: 'Continue', onClick: () => next() }, { onSkip: () => next(), skipLabel: 'I will do this later' })}
          </section>
        )}

        {step.id === 'done' && (
          <section>
            <h1>You are all set.</h1>
            <p className="sw-lede">
              Sign in with the administrator account you just made. If something ever looks wrong, open <b>Health</b> in the console:
              it explains the problem in plain words and offers a Fix it button.
            </p>
            {footer({ label: 'Open Veyron', onClick: () => finish('') })}
          </section>
        )}

        {error && <p className="sw-error big" role="alert">{plain(error)}</p>}
      </div>
    </main>
  );
}
