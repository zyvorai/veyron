import { describe, expect, it } from 'vitest';
import { parseSshKeys, sshKeyError } from '../access.js';
import { generateSshKeyPair, keyFileName, privateKeyFile, publicKeyLine, sshConfigBlock } from '../sshKeygen.js';

const unb64 = (s) => Uint8Array.from(Buffer.from(s, 'base64'));

describe('generated SSH keys', () => {
  it('makes a public key the create form accepts', async () => {
    const { publicKey } = await generateSshKeyPair('veyron-web');
    expect(publicKey).toMatch(/^ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA\S+ veyron-web$/);
    expect(sshKeyError(publicKey)).toBe('');
    expect(parseSshKeys(publicKey)).toEqual([publicKey]);
  });

  it('makes an OpenSSH private key whose public half is the public key', async () => {
    const { publicKey, privateKey } = await generateSshKeyPair('c');
    const lines = privateKey.trim().split('\n');
    expect(lines[0]).toBe('-----BEGIN OPENSSH PRIVATE KEY-----');
    expect(lines.at(-1)).toBe('-----END OPENSSH PRIVATE KEY-----');
    expect(Math.max(...lines.slice(1, -1).map((l) => l.length))).toBeLessThanOrEqual(70);
    const bytes = unb64(lines.slice(1, -1).join(''));
    expect(Buffer.from(bytes.slice(0, 15)).toString('latin1')).toBe('openssh-key-v1\0');
    // The public blob the file carries is the one in the authorized_keys line.
    expect(Buffer.from(bytes).includes(Buffer.from(unb64(publicKey.split(' ')[1])))).toBe(true);
  });

  it('pads an unencrypted key to the 8-byte block', () => {
    const seed = new Uint8Array(32).fill(1);
    const pub = new Uint8Array(32).fill(2);
    for (const comment of ['', 'a', 'abcd', 'abcdefgh', 'veyron-web-01']) {
      const raw = unb64(privateKeyFile(seed, pub, comment, Uint8Array.of(9, 9, 9, 9)).split('\n').slice(1, -2).join(''));
      const view = new DataView(raw.buffer);
      let at = 15; // after "openssh-key-v1\0"
      const skipString = () => { at += 4 + view.getUint32(at); };
      skipString(); skipString(); skipString(); // cipher, kdf, kdf options
      expect(view.getUint32(at)).toBe(1); at += 4; // one key
      skipString(); // public blob
      const privLen = view.getUint32(at);
      expect(privLen % 8).toBe(0);
      expect(at + 4 + privLen).toBe(raw.length);
      // the two check words match, and the padding counts 1, 2, 3…
      expect(view.getUint32(at + 4)).toBe(view.getUint32(at + 8));
      const priv = raw.slice(at + 4);
      const pad = priv.length - (4 + 4 + 4 + 11 + 4 + 32 + 4 + 64 + 4 + comment.length);
      expect(Array.from(priv.slice(priv.length - pad))).toEqual(Array.from({ length: pad }, (_, i) => i + 1));
    }
  });

  it('gives a different pair each time', async () => {
    const a = await generateSshKeyPair('x');
    const b = await generateSshKeyPair('x');
    expect(a.publicKey).not.toBe(b.publicKey);
    expect(a.privateKey).not.toBe(b.privateKey);
  });

  it('formats the public line from raw key bytes', () => {
    expect(publicKeyLine(new Uint8Array(32), '')).toMatch(/^ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA/);
  });
});

describe('key file and config', () => {
  it('names the file after the machine', () => {
    expect(keyFileName('Web 01')).toBe('id_ed25519_web-01');
    expect(keyFileName('')).toBe('id_ed25519_veyron');
  });
  it('writes a config block that names the key file', () => {
    const c = sshConfigBlock({ machine: 'web-01', file: 'id_ed25519_web-01' });
    expect(c).toContain('Host web-01');
    expect(c).toContain('IdentityFile ~/.ssh/id_ed25519_web-01');
    expect(c).toContain('<node address>');
    expect(sshConfigBlock({ machine: 'a', file: 'f', host: '10.0.0.5', port: 2231, user: 'ubuntu' })).toMatch(/HostName 10\.0\.0\.5\n {2}Port 2231\n {2}User ubuntu/);
  });
});
