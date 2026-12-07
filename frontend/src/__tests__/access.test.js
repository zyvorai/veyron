import { describe, expect, it } from 'vitest';
import { accessCloudInit, parseSshKeys, sshKeyError } from '../access.js';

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
