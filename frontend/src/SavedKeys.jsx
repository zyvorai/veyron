import { useEffect, useState } from 'react';
import { getAuthUser } from './api.js';
import {
  fetchGithubKeys,
  githubUserError,
  keyId,
  loadSavedKeys,
  rememberPicked,
  rememberedPicks,
  removeKey,
  saveKey,
  unsavedKeys,
} from './savedKeys.js';

const store = () => {
  try {
    return globalThis.localStorage;
  } catch {
    return null;
  }
};

/**
 * Saved public keys, GitHub import and "Save this key" for the create form's login step.
 * `typed` is the key textarea, `picked` the ticked saved keys; `onAdd(line)` puts a key into the textarea.
 */
export function SavedKeys({ typed, picked, setPicked, onAdd }) {
  const user = getAuthUser()?.username || '';
  const st = store();
  const [saved, setSaved] = useState(() => (st ? loadSavedKeys(st, user) : []));
  const [names, setNames] = useState({});
  const [msg, setMsg] = useState('');
  const [gh, setGh] = useState('');
  const [ghState, setGhState] = useState({ busy: false, error: '', keys: [] });

  // Tick what was ticked last time.
  useEffect(() => {
    if (st) setPicked(rememberedPicks(st, user));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const pick = (key, on) => {
    const next = on ? [...picked, key] : picked.filter((k) => keyId(k) !== keyId(key));
    setPicked(next);
    if (st) rememberPicked(st, user, next);
  };
  const save = (key) => {
    if (!st) return setMsg('This browser cannot store keys.');
    const r = saveKey(st, user, key, names[key]);
    if (r.error) return setMsg(r.error);
    setSaved(r.keys);
    setMsg('Saved. It will be offered on your next machine.');
    return undefined;
  };
  const remove = (key) => {
    if (!st) return;
    setSaved(removeKey(st, user, key));
    setPicked(picked.filter((k) => keyId(k) !== keyId(key)));
  };
  const lookup = async () => {
    const bad = githubUserError(gh);
    if (bad) return setGhState({ busy: false, error: bad, keys: [] });
    setGhState({ busy: true, error: '', keys: [] });
    const r = await fetchGithubKeys(gh);
    setGhState({ busy: false, error: r.error || '', keys: r.keys || [] });
    return undefined;
  };

  const unsaved = unsavedKeys(typed, saved);
  return (
    <div className="create-savedkeys">
      {saved.length > 0 && (
        <fieldset className="create-saved">
          <legend className="ops-hint">Use my saved keys</legend>
          {saved.map((e) => (
            <div key={keyId(e.key)} className="create-keygen">
              <label className="create-ack">
                <input type="checkbox" checked={picked.some((k) => keyId(k) === keyId(e.key))} onChange={(ev) => pick(e.key, ev.target.checked)} />
                <span>{e.name}</span>
              </label>
              <button type="button" className="btn sm secondary" onClick={() => remove(e.key)} aria-label={`Forget saved key ${e.name}`}>Forget</button>
            </div>
          ))}
        </fieldset>
      )}
      {unsaved.map((k) => (
        <div key={keyId(k)} className="create-keygen">
          <input
            className="create-key-name"
            value={names[k] || ''}
            onChange={(e) => setNames({ ...names, [k]: e.target.value })}
            placeholder={`Name (${k.split(/\s+/).slice(2).join(' ') || 'My key'})`}
            aria-label="Name for this key"
            maxLength={60}
          />
          <button type="button" className="btn sm secondary" onClick={() => save(k)}>Save this key</button>
        </div>
      ))}
      {msg && <p className="ops-hint" role="status">{msg}</p>}
      <div className="create-keygen">
        <input
          value={gh}
          onChange={(e) => setGh(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              lookup();
            }
          }}
          placeholder="GitHub username"
          aria-label="GitHub username"
          spellCheck={false}
          autoCapitalize="none"
          maxLength={39}
        />
        <button type="button" className="btn sm secondary" onClick={lookup} disabled={ghState.busy}>
          {ghState.busy ? 'Looking…' : 'Import from GitHub'}
        </button>
      </div>
      {ghState.error && <p className="ops-hint create-key-err" role="alert">{ghState.error}</p>}
      {ghState.keys.map((k) => (
        <div key={keyId(k)} className="create-keygen">
          <code className="create-key-short">{k.split(/\s+/)[0]} …{k.split(/\s+/)[1].slice(-12)}</code>
          <button type="button" className="btn sm secondary" onClick={() => onAdd(k)}>Add</button>
        </div>
      ))}
    </div>
  );
}
