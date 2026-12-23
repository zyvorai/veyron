import { describe, expect, it } from 'vitest';
import { parse } from 'yaml';
import { accessCloudInit } from '../access.js';
import { applyPreset, buildCloudConfig, emptyFields, fieldProblems, mergeCloudConfig, newFile, newUser, secretWarnings, splitList, validateCloudConfig } from '../cloudConfig.js';

const K1 = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl dev@laptop';
const K2 = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB ops@box';
const body = (t) => parse(t);

describe('buildCloudConfig', () => {
  it('is empty for empty fields', () => expect(buildCloudConfig(emptyFields())).toBe(''));
  it('builds the simple fields', () => {
    const f = { ...emptyFields(), hostname: 'web1', timezone: 'Europe/Berlin', packages: 'git, curl\njq,git', update: true, upgrade: true, commands: 'echo a, b\n\nsystemctl restart x' };
    const t = buildCloudConfig(f);
    expect(t.startsWith('#cloud-config\n')).toBe(true);
    expect(body(t)).toEqual({ hostname: 'web1', timezone: 'Europe/Berlin', package_update: true, package_upgrade: true, packages: ['git', 'curl', 'jq'], runcmd: ['echo a, b', 'systemctl restart x'] });
  });
  it('keeps the default user and gives extra users the keys', () => {
    const f = { ...emptyFields(), users: [{ ...newUser(), name: 'deploy', sudo: true }, { name: 'bob', sudo: false, keys: false }] };
    const o = body(buildCloudConfig(f, [K1]));
    expect(o.users[0]).toBe('default');
    expect(o.users[1]).toEqual({ name: 'deploy', shell: '/bin/bash', sudo: 'ALL=(ALL) NOPASSWD:ALL', ssh_authorized_keys: [K1] });
    expect(o.users[2]).toEqual({ name: 'bob', shell: '/bin/bash' });
  });
  it('writes files with a quoted mode', () => {
    const f = { ...emptyFields(), files: [{ path: '/etc/motd', content: 'hi\nthere\n', mode: '0644' }] };
    const t = buildCloudConfig(f);
    expect(body(t).write_files).toEqual([{ path: '/etc/motd', permissions: '0644', content: 'hi\nthere\n' }]);
    expect(t).toMatch(/permissions: ["']0644["']/);
  });
  it('cannot be injected through field text', () => {
    const evil = 'x\nruncmd:\n  - rm -rf /\n#cloud-config: {a';
    const f = { ...emptyFields(), hostname: evil, packages: evil, commands: evil, files: [{ path: `/etc/${evil}`, content: evil, mode: '0644' }] };
    const o = body(buildCloudConfig(f));
    expect(Object.keys(o).sort()).toEqual(['hostname', 'packages', 'runcmd', 'write_files']);
    expect(o.hostname).toBe(evil);
    expect(o.write_files[0].content).toBe(evil);
    // each line of the command field is its own command, never a new key
    expect(o.runcmd).toEqual(evil.split('\n').map((s) => s.trim()).filter(Boolean));
    expect(o.packages).toEqual(['x', 'runcmd:', '- rm -rf /', '#cloud-config: {a']);
  });
});

describe('fieldProblems', () => {
  it('flags bad values', () => {
    const f = { ...emptyFields(), hostname: 'bad host', timezone: '../etc', users: [{ ...newUser(), name: 'Root!' }], files: [{ ...newFile(), path: 'rel', mode: '9' }] };
    expect(fieldProblems(f)).toHaveLength(5);
    expect(fieldProblems({ ...emptyFields(), hostname: 'web-1.example.com', timezone: 'UTC' })).toEqual([]);
  });
});

describe('presets', () => {
  it('adds nginx once', () => {
    let f = applyPreset({ ...emptyFields(), packages: 'git' }, 'nginx');
    f = applyPreset(f, 'nginx');
    expect(splitList(f.packages)).toEqual(['git', 'nginx']);
    expect(f.commands).toBe('systemctl enable --now nginx');
  });
});

describe('validateCloudConfig', () => {
  it('accepts empty and valid text', () => {
    expect(validateCloudConfig('').error).toBe('');
    expect(validateCloudConfig('#cloud-config\npackages: [git]\n').error).toBe('');
    expect(validateCloudConfig('#cloud-config\n').error).toBe('');
  });
  it('rejects a missing header, bad YAML and non-mappings', () => {
    expect(validateCloudConfig('packages: [git]').error).toMatch(/#cloud-config/);
    expect(validateCloudConfig('#cloud-config-x\na: 1').error).toMatch(/#cloud-config/);
    expect(validateCloudConfig('#cloud-config\npackages: [git').error).toMatch(/Not valid YAML/);
    expect(validateCloudConfig('#cloud-config\n- a\n- b\n').error).toMatch(/mapping/);
    expect(validateCloudConfig('#cloud-config\njust text').error).toMatch(/mapping|YAML/);
    expect(validateCloudConfig('#cloud-config\na: 1\na: 2\n').error).toMatch(/YAML/);
    expect(validateCloudConfig('#cloud-config\nssh_authorized_keys: abc\n').error).toMatch(/list/);
  });
  it('warns about secrets', () => {
    expect(validateCloudConfig('#cloud-config\nchpasswd:\n  list: |\n    a:b\n').warnings).toHaveLength(1);
    expect(validateCloudConfig('#cloud-config\nusers:\n  - name: a\n    passwd: $6$x\n').warnings).toHaveLength(1);
    expect(validateCloudConfig('#cloud-config\nwrite_files:\n  - content: |\n      -----BEGIN OPENSSH PRIVATE KEY-----\n').warnings).toHaveLength(1);
    expect(secretWarnings('#cloud-config\nusers:\n  - lock_passwd: true\n')).toEqual([]);
    expect(secretWarnings('#cloud-config\npackages: [git]\n')).toEqual([]);
  });
});

describe('mergeCloudConfig', () => {
  it('sends nothing for nothing', () => {
    expect(mergeCloudConfig('', '')).toBeUndefined();
    expect(mergeCloudConfig('#cloud-config\n', '')).toBeUndefined();
  });
  it('matches the key-only output when there is no config', () => {
    expect(mergeCloudConfig('', K1)).toBe(accessCloudInit(K1));
    expect(mergeCloudConfig('#cloud-config\n', K1)).toBe(accessCloudInit(K1));
  });
  it('returns the config untouched when there are no keys', () => {
    expect(mergeCloudConfig('#cloud-config\npackages: [git]', '')).toBe('#cloud-config\npackages: [git]\n');
  });
  it('adds keys to a config, keeping comments and everything else', () => {
    const out = mergeCloudConfig('#cloud-config\n# my note\npackages: [git]\n', `${K1}\n${K2}\n${K1}`);
    expect(out.startsWith('#cloud-config\n')).toBe(true);
    expect(out).toContain('# my note');
    expect(body(out)).toEqual({ packages: ['git'], ssh_authorized_keys: [K1, K2] });
  });
  it('does not duplicate keys already in the config', () => {
    const cfg = `#cloud-config\nssh_authorized_keys:\n  - ${K1}\nruncmd: [ls]\n`;
    const out = mergeCloudConfig(cfg, `${K1}\n${K2}`);
    expect(body(out)).toEqual({ ssh_authorized_keys: [K1, K2], runcmd: ['ls'] });
    expect(mergeCloudConfig(cfg, K1)).toBe(cfg);
  });
  it('handles an empty ssh_authorized_keys and user-owned extra-user keys', () => {
    expect(body(mergeCloudConfig('#cloud-config\nssh_authorized_keys:\n', K1)).ssh_authorized_keys).toEqual([K1]);
    const cfg = buildCloudConfig({ ...emptyFields(), users: [{ ...newUser(), name: 'deploy' }] }, [K1]);
    const o = body(mergeCloudConfig(cfg, K1));
    expect(o.ssh_authorized_keys).toEqual([K1]);
    expect(o.users[1].ssh_authorized_keys).toEqual([K1]);
  });
  it('leaves invalid text alone and ignores invalid keys', () => {
    expect(mergeCloudConfig('#cloud-config\na: [', K1)).toBe('#cloud-config\na: [\n');
    expect(mergeCloudConfig('#cloud-config\na: 1\n', 'not a key')).toBe('#cloud-config\na: 1\n');
  });
});
