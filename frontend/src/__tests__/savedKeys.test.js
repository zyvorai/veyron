import { describe, expect, it, vi } from 'vitest';
import { fetchGithubKeys, githubUserError, loadSavedKeys, mergeKeys, parseGithubKeys, rememberPicked, rememberedPicks, removeKey, saveKey, unsavedKeys } from '../savedKeys.js';

const A = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl dev@laptop';
const A2 = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl other';
const B = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB work';

const memory = () => {
  const m = new Map();
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), dump: () => [...m.values()].join('|') };
};

describe('saved keys store', () => {
  it('saves, names from the comment, and refuses duplicates', () => {
    const st = memory();
    expect(saveKey(st, 'ann', A, '').keys).toEqual([{ name: 'dev@laptop', key: A }]);
    expect(saveKey(st, 'ann', A2, 'x').error).toMatch(/already/);
    expect(saveKey(st, 'ann', B, '  Work  ').keys.map((e) => e.name)).toEqual(['dev@laptop', 'Work']);
  });
  it('keeps users apart', () => {
    const st = memory();
    saveKey(st, 'ann', A);
    expect(loadSavedKeys(st, 'bob')).toEqual([]);
  });
  it('never stores a private key or junk', () => {
    const st = memory();
    expect(saveKey(st, 'ann', '-----BEGIN OPENSSH PRIVATE KEY-----').error).toMatch(/private key/);
    expect(saveKey(st, 'ann', 'hello').error).toBeTruthy();
    expect(saveKey(st, 'ann', `${A}\n${B}`).error).toBeTruthy();
    expect(st.dump()).not.toMatch(/PRIVATE/);
  });
  it('drops tampered entries on load', () => {
    const st = memory();
    st.setItem('veyron.sshKeys.v1', JSON.stringify({ ann: [{ name: 'x', key: 'nope' }, { name: 'ok', key: A }, 7] }));
    expect(loadSavedKeys(st, 'ann')).toEqual([{ name: 'ok', key: A }]);
  });
  it('remembers ticked keys and forgets removed ones', () => {
    const st = memory();
    saveKey(st, 'ann', A);
    saveKey(st, 'ann', B);
    rememberPicked(st, 'ann', [A, B]);
    expect(rememberedPicks(st, 'ann')).toEqual([A, B]);
    removeKey(st, 'ann', A2);
    expect(rememberedPicks(st, 'ann')).toEqual([B]);
  });
  it('works when storage throws', () => {
    const st = { getItem: () => { throw new Error('no'); }, setItem: () => { throw new Error('no'); } };
    expect(loadSavedKeys(st, 'ann')).toEqual([]);
    expect(saveKey(st, 'ann', A).error).toBeTruthy();
  });
});

describe('merge and unsaved', () => {
  it('merges typed and picked without repeating a key', () => {
    expect(mergeKeys(A, [A2, B])).toBe(`${A}\n${B}`);
    expect(mergeKeys('', [])).toBe('');
    expect(mergeKeys('garbage', [B])).toBe(`garbage\n${B}`);
  });
  it('lists only valid unsaved keys', () => {
    expect(unsavedKeys(`${A}\n${B}\nbad`, [{ name: 'a', key: A2 }])).toEqual([B]);
  });
});

describe('github import', () => {
  it('accepts GitHub logins only', () => {
    for (const ok of ['a', 'octocat', 'a-b', 'A1-b2', 'x'.repeat(39)]) expect(githubUserError(ok)).toBe('');
    for (const bad of ['', ' ', '-a', 'a-', 'a--b', 'a_b', 'a/b', 'a b', 'a?x=1', '../x', 'x'.repeat(40), 'a@b']) expect(githubUserError(bad)).not.toBe('');
  });
  it('keeps only valid public keys', () => {
    expect(parseGithubKeys([{ key: A }, { key: 'junk' }, null, { key: 5 }, { key: `${A}\n${B}` }])).toEqual([A]);
    expect(parseGithubKeys({})).toEqual([]);
  });
  it('sends only the username, without credentials', async () => {
    const f = vi.fn().mockResolvedValue({ ok: true, status: 200, json: async () => [{ id: 1, key: A }] });
    expect(await fetchGithubKeys(' octocat ', f)).toEqual({ keys: [A] });
    const [url, init] = f.mock.calls[0];
    expect(url).toBe('https://api.github.com/users/octocat/keys');
    expect(init.credentials).toBe('omit');
    expect(init.referrerPolicy).toBe('no-referrer');
    expect(Object.keys(init.headers)).toEqual(['Accept']);
  });
  it('does not fetch for a bad name', async () => {
    const f = vi.fn();
    expect((await fetchGithubKeys('a/../b', f)).error).toMatch(/valid/);
    expect(f).not.toHaveBeenCalled();
  });
  it('explains unknown user, no keys, rate limit and network failure', async () => {
    const r = (o) => vi.fn().mockResolvedValue(o);
    expect((await fetchGithubKeys('nobody', r({ ok: false, status: 404 }))).error).toMatch(/no user named "nobody"/);
    expect((await fetchGithubKeys('nobody', r({ ok: true, status: 200, json: async () => [] }))).error).toMatch(/no public SSH keys/);
    expect((await fetchGithubKeys('nobody', r({ ok: false, status: 403 }))).error).toMatch(/rate/);
    expect((await fetchGithubKeys('nobody', r({ ok: false, status: 500 }))).error).toMatch(/500/);
    expect((await fetchGithubKeys('nobody', vi.fn().mockRejectedValue(new Error('x')))).error).toMatch(/Could not reach/);
    expect((await fetchGithubKeys('nobody', r({ ok: true, status: 200, json: async () => { throw new Error('x'); } }))).error).toMatch(/could not be read/);
  });
});
