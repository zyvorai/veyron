// Saved SSH public keys for the create-machine form.
//
// Storage is this browser's localStorage, one list per signed-in user. Only public keys are ever stored: every key
// passes sshKeyError() on the way in, and a private key is rejected by it. The generated private key is never given
// to this module.
import { parseSshKeys, sshKeyError } from './access.js';

const KEYS = 'veyron.sshKeys.v1';
const LAST = 'veyron.sshKeys.last.v1';
export const MAX_SAVED = 50;
export const GITHUB_API = 'https://api.github.com';

/** A key's identity: type and base64 body, ignoring the trailing comment. */
export const keyId = (line) => String(line || '').trim().split(/\s+/).slice(0, 2).join(' ');

const scope = (user) => String(user || 'anonymous');

function read(storage, key, user) {
  try {
    const all = JSON.parse(storage.getItem(key) || '{}');
    const v = all && typeof all === 'object' ? all[scope(user)] : undefined;
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

function write(storage, key, user, value) {
  try {
    const all = JSON.parse(storage.getItem(key) || '{}');
    storage.setItem(key, JSON.stringify({ ...(all && typeof all === 'object' ? all : {}), [scope(user)]: value }));
    return true;
  } catch {
    return false;
  }
}

/** A name for a new saved key: the trimmed input, else the key's comment, else a fallback. */
export function defaultKeyName(key, name) {
  const given = String(name || '').trim();
  if (given) return given.slice(0, 60);
  const comment = String(key || '').trim().split(/\s+/).slice(2).join(' ');
  return (comment || 'My key').slice(0, 60);
}

/** The saved keys, `[{ name, key }]`. Entries that are not valid public keys are dropped. */
export function loadSavedKeys(storage, user) {
  return read(storage, KEYS, user).filter((e) => e && typeof e.name === 'string' && typeof e.key === 'string' && e.key && !sshKeyError(e.key));
}

/** Saves a public key. Returns `{ keys }` or `{ error }`. A key that is already saved is not added twice. */
export function saveKey(storage, user, key, name) {
  const line = String(key || '').trim();
  if (!line || parseSshKeys(line).length !== 1) return { error: 'Save one public key at a time.' };
  const bad = sshKeyError(line);
  if (bad) return { error: bad };
  const keys = loadSavedKeys(storage, user);
  if (keys.some((e) => keyId(e.key) === keyId(line))) return { error: 'That key is already saved.' };
  if (keys.length >= MAX_SAVED) return { error: `You can save up to ${MAX_SAVED} keys.` };
  const next = [...keys, { name: defaultKeyName(line, name), key: line }];
  return write(storage, KEYS, user, next) ? { keys: next } : { error: 'This browser would not store the key.' };
}

export function removeKey(storage, user, key) {
  const next = loadSavedKeys(storage, user).filter((e) => keyId(e.key) !== keyId(key));
  write(storage, KEYS, user, next);
  const last = read(storage, LAST, user).filter((id) => id !== keyId(key));
  write(storage, LAST, user, last);
  return next;
}

/** Remember which saved keys were ticked (by key identity) for the next create. */
export function rememberPicked(storage, user, lines) {
  return write(storage, LAST, user, [...new Set((lines || []).map(keyId))]);
}

/** The saved keys that were ticked last time and still exist, as key lines. */
export function rememberedPicks(storage, user) {
  const ids = new Set(read(storage, LAST, user));
  return loadSavedKeys(storage, user).filter((e) => ids.has(keyId(e.key))).map((e) => e.key);
}

/** The keys to send: the typed or pasted text plus the ticked saved keys, without repeats (same key, any comment). */
export function mergeKeys(typed, picked) {
  const seen = new Set();
  const out = [];
  for (const line of [...parseSshKeys(typed), ...(picked || [])]) {
    const id = keyId(line);
    if (!seen.has(id)) {
      seen.add(id);
      out.push(line);
    }
  }
  return out.join('\n');
}

/** Valid keys in the typed text that are not saved yet, so the form can offer "Save this key". */
export function unsavedKeys(typed, saved) {
  const have = new Set((saved || []).map((e) => keyId(e.key)));
  return parseSshKeys(typed).filter((l) => !sshKeyError(l) && !have.has(keyId(l)));
}

/** GitHub login rules: 1-39 letters, digits or single hyphens, not starting or ending with a hyphen. */
export function githubUserError(name) {
  const u = String(name || '').trim();
  if (!u) return 'Enter a GitHub username.';
  if (!/^[A-Za-z0-9](?:[A-Za-z0-9]|-(?=[A-Za-z0-9])){0,38}$/.test(u)) return 'That is not a valid GitHub username.';
  return '';
}

/** Public keys from the GitHub API's `[{ id, key }]` reply; anything that is not a valid public key is skipped. */
export function parseGithubKeys(body) {
  if (!Array.isArray(body)) return [];
  return body.map((e) => (e && typeof e.key === 'string' ? e.key.trim() : '')).filter((k) => k && parseSshKeys(k).length === 1 && !sshKeyError(k));
}

/**
 * Fetches a user's public keys. Only the username is sent (in the URL), with no cookies, referrer or headers beyond
 * Accept. Resolves to `{ keys }` or `{ error }`.
 */
export async function fetchGithubKeys(user, fetchFn = globalThis.fetch) {
  const bad = githubUserError(user);
  if (bad) return { error: bad };
  const login = String(user).trim();
  let res;
  try {
    res = await fetchFn(`${GITHUB_API}/users/${login}/keys`, {
      headers: { Accept: 'application/vnd.github+json' },
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
    });
  } catch {
    return { error: 'Could not reach GitHub. Check your connection and try again.' };
  }
  if (res.status === 404) return { error: `GitHub has no user named "${login}".` };
  if (res.status === 403 || res.status === 429) return { error: 'GitHub is rate limiting requests. Try again later.' };
  if (!res.ok) return { error: `GitHub answered ${res.status}. Try again later.` };
  let body;
  try {
    body = await res.json();
  } catch {
    return { error: 'GitHub sent a reply that could not be read.' };
  }
  const keys = parseGithubKeys(body);
  if (!keys.length) return { error: `${login} has no public SSH keys on GitHub that can be used here.` };
  return { keys };
}
