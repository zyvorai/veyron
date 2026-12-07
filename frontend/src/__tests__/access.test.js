import { describe, expect, it } from 'vitest';
import { accessCloudInit, parseSshKeys, preferredTemplate, sshForwardHint, sshKeyError } from '../access.js';

const KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl dev@laptop';

describe('access', () => {
  it('builds cloud-config for one or several keys', () => {
    expect(accessCloudInit(KEY)).toBe(`#cloud-config\nssh_authorized_keys:\n  - "${KEY}"\n`);
    expect(accessCloudInit(`${KEY}\n\n# work\n${KEY}`).match(/- "/g)).toHaveLength(2);
  });
  it('is undefined for nothing or for a bad key', () => {
    expect(accessCloudInit('')).toBeUndefined();
    expect(accessCloudInit(undefined)).toBeUndefined();
    expect(accessCloudInit('not a key')).toBeUndefined();
  });
  it('says what is wrong', () => {
    expect(sshKeyError('')).toBe('');
    expect(sshKeyError(KEY)).toBe('');
    expect(sshKeyError('-----BEGIN OPENSSH PRIVATE KEY-----')).toMatch(/private key/);
    expect(sshKeyError('hello')).toMatch(/public key/);
  });
  it('ignores comments and blanks', () => {
    expect(parseSshKeys('# a\n\n  b  \r\nc')).toEqual(['b', 'c']);
  });
});


describe('sshForwardHint', () => {
  it('names the port and the user when known', () => {
    expect(sshForwardHint({ data: { ssh_port: 2231, ssh_user: 'ops' } })).toBe('SSH: ssh -p 2231 ops@<node>');
  });
  it('shows only the port without a user, and nothing without a forward', () => {
    expect(sshForwardHint({ ssh_port: 2231 })).toBe('SSH forwarded on node port 2231');
    expect(sshForwardHint({ data: { ssh_port: null } })).toBe('');
  });
});

describe('preferredTemplate', () => {
  it('prefers Ubuntu 24.04, else any Ubuntu, else the first', () => {
    const t = (...n) => n.map((name) => ({ name }));
    expect(preferredTemplate(t('almalinux-10', 'ubuntu-22.04', 'ubuntu-24.04'))).toBe('ubuntu-24.04');
    expect(preferredTemplate(t('almalinux-10', 'ubuntu-22.04'))).toBe('ubuntu-22.04');
    expect(preferredTemplate(t('almalinux-10', 'rocky-9'))).toBe('almalinux-10');
    expect(preferredTemplate([])).toBe('');
  });
});
