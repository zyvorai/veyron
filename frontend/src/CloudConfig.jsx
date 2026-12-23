import { useEffect, useMemo, useRef, useState } from 'react';
import { parseSshKeys, sshKeyError } from './access.js';
import { PRESETS, applyPreset, buildCloudConfig, emptyFields, fieldProblems, newFile, newUser, validateCloudConfig } from './cloudConfig.js';

/**
 * "Customize first boot" section of the create form. Reports `{ text, error }` to the parent: `text` is the
 * cloud-config as shown (merged with the SSH keys by `mergeCloudConfig` at create time), `error` blocks Create.
 */
export function CloudConfig({ keysText, onChange }) {
  const [open, setOpen] = useState(false);
  const [f, setF] = useState(emptyFields);
  const [text, setText] = useState('');
  const keys = useMemo(() => (sshKeyError(keysText) ? [] : parseSshKeys(keysText)), [keysText]);
  const problems = fieldProblems(f);
  const built = problems.length ? null : buildCloudConfig(f, keys);
  // Follow the fields while the text is still what they generated; once the text is edited by hand, leave it alone.
  const last = useRef('');
  useEffect(() => {
    if (built === null) return;
    setText((t) => (t === last.current ? built : t));
    last.current = built;
  }, [built]);

  const check = validateCloudConfig(text);
  const error = check.error;
  useEffect(() => {
    onChange({ text, error });
  }, [text, error, onChange]);

  const synced = built !== null && text === built;
  const set = (patch) => setF((p) => ({ ...p, ...patch }));
  const setRow = (key, i, patch) => set({ [key]: f[key].map((r, j) => (j === i ? { ...r, ...patch } : r)) });
  const dropRow = (key, i) => set({ [key]: f[key].filter((_, j) => j !== i) });
  const copy = () => navigator.clipboard?.writeText(text).catch(() => {});
  const reset = () => setText(built ?? '');
  const used = text.trim() && !validateCloudConfig(text).error && text.trim() !== '#cloud-config';

  return (
    <div className="cc">
      <button type="button" className="btn sm secondary cc-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? 'Hide' : 'Show'}: Customize first boot (cloud-config){used ? ' · in use' : ''}
      </button>
      {open && (
        <div className="cc-body">
          <div className="cc-fields">
            <p className="ops-hint">Optional. Runs once, the first time the machine boots. Your SSH key from above is added for you.</p>
            <label className="cc-row">Hostname
              <input value={f.hostname} onChange={(e) => set({ hostname: e.target.value })} placeholder="web-1" spellCheck={false} autoCapitalize="none" />
            </label>
            <label className="cc-row">Timezone
              <input value={f.timezone} onChange={(e) => set({ timezone: e.target.value })} placeholder="Europe/Berlin" spellCheck={false} autoCapitalize="none" />
            </label>
            <label className="cc-row">Packages to install (comma or one per line)
              <textarea rows={2} value={f.packages} onChange={(e) => set({ packages: e.target.value })} placeholder="git, curl" spellCheck={false} />
            </label>
            <label className="create-ack">
              <input type="checkbox" checked={f.update} onChange={(e) => set({ update: e.target.checked })} />
              <span>Refresh the package index first</span>
            </label>
            <label className="create-ack">
              <input type="checkbox" checked={f.upgrade} onChange={(e) => set({ upgrade: e.target.checked })} />
              <span>Upgrade installed packages (slower first boot)</span>
            </label>
            <div className="cc-row">Presets
              <div className="create-keygen">
                {PRESETS.map((p) => (
                  <button key={p.id} type="button" className="btn sm secondary" onClick={() => setF((x) => applyPreset(x, p.id))}>{p.label}</button>
                ))}
              </div>
            </div>

            <div className="cc-row">Extra users
              {f.users.map((u, i) => (
                <div key={i} className="cc-sub">
                  <input value={u.name} onChange={(e) => setRow('users', i, { name: e.target.value })} placeholder="deploy" aria-label={`User ${i + 1} name`} spellCheck={false} autoCapitalize="none" />
                  <label className="create-ack"><input type="checkbox" checked={u.sudo} onChange={(e) => setRow('users', i, { sudo: e.target.checked })} /><span>sudo, no password</span></label>
                  <label className="create-ack"><input type="checkbox" checked={u.keys} disabled={!keys.length} onChange={(e) => setRow('users', i, { keys: e.target.checked })} /><span>Allow my SSH key{keys.length ? '' : ' (add one above)'}</span></label>
                  <button type="button" className="btn sm secondary" onClick={() => dropRow('users', i)}>Remove</button>
                </div>
              ))}
              <div><button type="button" className="btn sm secondary" onClick={() => set({ users: [...f.users, newUser()] })}>Add a user</button></div>
            </div>

            <div className="cc-row">Files to write
              {f.files.map((x, i) => (
                <div key={i} className="cc-sub">
                  <input value={x.path} onChange={(e) => setRow('files', i, { path: e.target.value })} placeholder="/etc/motd" aria-label={`File ${i + 1} path`} spellCheck={false} />
                  <input className="cc-mode" value={x.mode} onChange={(e) => setRow('files', i, { mode: e.target.value })} aria-label={`File ${i + 1} mode`} spellCheck={false} />
                  <textarea rows={3} value={x.content} onChange={(e) => setRow('files', i, { content: e.target.value })} placeholder="File content" aria-label={`File ${i + 1} content`} spellCheck={false} />
                  <button type="button" className="btn sm secondary" onClick={() => dropRow('files', i)}>Remove</button>
                </div>
              ))}
              <div><button type="button" className="btn sm secondary" onClick={() => set({ files: [...f.files, newFile()] })}>Add a file</button></div>
            </div>

            <label className="cc-row">Commands to run on first boot (one per line)
              <textarea rows={3} value={f.commands} onChange={(e) => set({ commands: e.target.value })} placeholder="systemctl enable --now nginx" spellCheck={false} />
            </label>
            {problems.map((p) => (
              <p key={p} className="ops-hint create-key-err" role="alert">{p}</p>
            ))}
          </div>

          <div className="cc-out">
            <textarea
              className="create-key cc-text"
              rows={16}
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder={'#cloud-config\n# Fill in the fields, or paste your own.'}
              spellCheck={false}
              aria-label="cloud-config"
              aria-invalid={Boolean(error)}
            />
            <div className="create-keygen">
              <button type="button" className="btn sm secondary" onClick={copy} disabled={!text}>Copy</button>
              <button type="button" className="btn sm secondary" onClick={reset} disabled={built === null || synced}>Reset from fields</button>
            </div>
            {error && <p className="ops-hint create-key-err" role="alert">{error}</p>}
            {!error && !synced && text.trim() && <p className="ops-hint" role="status">The text was edited and no longer matches the fields. Further field changes will not overwrite it until you reset.</p>}
            {!error && !synced && !text.trim() && built && <p className="ops-hint">Text is empty, so no cloud-config is sent. Reset to fill it from the fields.</p>}
            {check.warnings.map((w) => (
              <p key={w} className="ops-hint create-key-err" role="alert">{w}</p>
            ))}
            <p className="ops-hint">Veyron adds this to the template’s own first-boot setup (lists are appended, other keys override). Do not put passwords or private keys here.</p>
          </div>
        </div>
      )}
    </div>
  );
}
