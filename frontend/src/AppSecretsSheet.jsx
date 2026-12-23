import { plainText } from './apps.js';
import { useState } from 'react';
import { DEFAULT_SECRET_LENGTH, SECRET_LENGTHS, SECRET_SHOWN_ONCE, generateSecret, secretEnv, secretsGate } from './secretGen.js';
import { validateForm } from './dialogCore.js';

const copy = (value) => navigator.clipboard?.writeText(value).catch(() => {});

/** One generated password: visible, copyable, and flagged as shown once. Held in React state only. */
function SecretRow({ name, s, onChange, onClear }) {
  const [show, setShow] = useState(true);
  const [length, setLength] = useState(DEFAULT_SECRET_LENGTH);
  const make = () => onChange({ value: generateSecret(length), copied: false, saved: false });
  return (
    <div className="create-keygen-box">
      <div className="mono">{name}</div>
      {!s?.value ? (
        <p className="ops-hint">Veyron makes a password for this and keeps it in the app's Secret; it is not shown here. Or generate one now to see and copy it.</p>
      ) : (
        <>
          <p className="ops-hint" role="note"><strong>{SECRET_SHOWN_ONCE}</strong></p>
          <input className="create-key" readOnly type={show ? 'text' : 'password'} value={s.value} onFocus={(e) => e.target.select()} aria-label={`Generated ${name}`} autoComplete="off" spellCheck={false} />
        </>
      )}
      <div className="create-keygen">
        <label>Length{' '}
          <select value={length} onChange={(e) => setLength(Number(e.target.value))} aria-label={`Length of ${name}`}>
            {SECRET_LENGTHS.map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
        </label>
        <button type="button" className="btn sm secondary" onClick={make}>{s?.value ? 'Generate again' : 'Generate'}</button>
        {s?.value && (
          <>
            <button type="button" className="btn sm secondary" onClick={() => setShow((v) => !v)}>{show ? 'Hide' : 'Show'}</button>
            <button type="button" className="btn sm secondary" onClick={() => { copy(s.value); onChange({ ...s, copied: true }); }}>Copy{s.copied ? 'ied' : ''}</button>
            <button type="button" className="btn sm secondary" onClick={onClear}>Let Veyron make it</button>
          </>
        )}
      </div>
      {s?.value && (
        <label className="create-ack">
          <input type="checkbox" checked={!!s.saved} onChange={(e) => onChange({ ...s, saved: e.target.checked })} />
          <span>I saved this. It cannot be shown again.</span>
        </label>
      )}
    </div>
  );
}

/**
 * The deploy form for a catalog app with passwords. `fields` are the normal form fields (apps.js catalogFields);
 * `credentials` the Secret keys the app takes. Generated values live in this component's state only and are
 * dropped when it closes. `onDeploy(values, secretEnv)` is called once the form is valid and every generated value is saved.
 */
export function AppSecretsSheet({ app, fields, credentials, onDeploy, onClose }) {
  const [values, setValues] = useState(() => Object.fromEntries(fields.map((f) => [f.name, f.defaultValue])));
  const [errors, setErrors] = useState({});
  const [secrets, setSecrets] = useState({});
  const gate = secretsGate(secrets);
  const submit = () => {
    const res = validateForm(fields, values);
    setErrors(res.errors);
    if (!res.ok || gate) return;
    onDeploy(values, secretEnv(secrets));
  };
  return (
    <div className="scrim dlg-scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="dlg" role="dialog" aria-modal="true" aria-label={`Deploy ${app.name}`} onKeyDown={(e) => e.key === 'Escape' && onClose()}>
        <div className="dlg-body">
          <h2 className="dlg-title">Deploy {app.name}</h2>
          <p className="dlg-msg">{plainText(app.description)} Image {app.image}.</p>
          {fields.map((f) => (
            <label key={f.name} className="dlg-field">
              <span>{f.label}</span>
              {f.options ? (
                <select value={values[f.name]} onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}>
                  {f.options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
                </select>
              ) : (
                <input value={values[f.name]} aria-invalid={errors[f.name] ? 'true' : undefined} autoComplete="off" onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))} />
              )}
              {errors[f.name] && <small className="dlg-err" role="alert">{errors[f.name]}</small>}
            </label>
          ))}
          <h3>Password{credentials.length > 1 ? 's' : ''}</h3>
          {credentials.map((k) => (
            <SecretRow key={k} name={k} s={secrets[k]} onChange={(s) => setSecrets((x) => ({ ...x, [k]: s }))} onClear={() => setSecrets((x) => { const { [k]: _drop, ...rest } = x; return rest; })} />
          ))}
          {gate && <small className="dlg-err" role="alert">{gate}</small>}
        </div>
        <div className="dlg-foot">
          <button type="button" className="btn sm" onClick={onClose}>Cancel</button>
          <button type="button" className="btn sm primary" disabled={!!gate} onClick={submit}>Deploy</button>
        </div>
      </div>
    </div>
  );
}
