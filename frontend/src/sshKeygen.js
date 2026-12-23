// Generate an SSH key pair in the browser for a new machine.
//
// The pair is made with the browser's own WebCrypto (Ed25519) and never leaves the page: Veyron receives only the
// public key, as cloud-init user-data. The private key is shown once so the user can copy it into ~/.ssh.

const enc = new TextEncoder();

const u32 = (n) => Uint8Array.of((n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255);

function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/** An SSH wire "string": a 32-bit length, then the bytes. */
const str = (bytes) => concat(u32(bytes.length), typeof bytes === 'string' ? enc.encode(bytes) : bytes);
const text = (s) => str(enc.encode(s));

function base64(bytes) {
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin);
}

/** The public key as one authorized_keys line: `ssh-ed25519 AAAA… comment`. */
export function publicKeyLine(pub, comment) {
  const blob = concat(text('ssh-ed25519'), str(pub));
  return `ssh-ed25519 ${base64(blob)}${comment ? ` ${comment}` : ''}`;
}

/** The private key in the OpenSSH file format (unencrypted `openssh-key-v1`), ready to save as ~/.ssh/<name>. */
export function privateKeyFile(seed, pub, comment, check = crypto.getRandomValues(new Uint8Array(4))) {
  const blob = concat(text('ssh-ed25519'), str(pub));
  let body = concat(check, check, text('ssh-ed25519'), str(pub), str(concat(seed, pub)), text(comment || ''));
  // An unencrypted key is padded to the 8-byte cipher block with 1, 2, 3, …
  const pad = (8 - (body.length % 8)) % 8;
  body = concat(body, Uint8Array.from({ length: pad }, (_, i) => i + 1));
  const file = concat(enc.encode('openssh-key-v1\0'), text('none'), text('none'), text(''), u32(1), str(blob), str(body));
  const lines = base64(file).match(/.{1,70}/g).join('\n');
  return `-----BEGIN OPENSSH PRIVATE KEY-----\n${lines}\n-----END OPENSSH PRIVATE KEY-----\n`;
}

/** Whether this browser can make Ed25519 keys (Chrome 137+, Firefox 129+, Safari 17+). */
export async function canGenerateSshKey() {
  try {
    await crypto.subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify']);
    return true;
  } catch {
    return false;
  }
}

/** A new pair: `{ publicKey, privateKey }`, both as text. Throws when the browser has no Ed25519. */
export async function generateSshKeyPair(comment) {
  const pair = await crypto.subtle.generateKey({ name: 'Ed25519' }, true, ['sign', 'verify']);
  const pub = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  // PKCS#8 for Ed25519 is a 16-byte header and the 32-byte seed.
  const seed = new Uint8Array(await crypto.subtle.exportKey('pkcs8', pair.privateKey)).slice(-32);
  return { publicKey: publicKeyLine(pub, comment), privateKey: privateKeyFile(seed, pub, comment) };
}

/** The file name to save the private key under: `id_ed25519_<machine>`. */
export function keyFileName(machine) {
  const slug = String(machine || '').toLowerCase().replace(/[^a-z0-9.-]+/g, '-').replace(/^-+|-+$/g, '');
  return slug ? `id_ed25519_${slug}` : 'id_ed25519_veyron';
}

/** A ~/.ssh/config block for the machine. The address, port and user are known only after it boots. */
export function sshConfigBlock({ machine, file, user, host, port }) {
  const alias = String(machine || '').toLowerCase().replace(/[^a-z0-9._-]+/g, '-') || 'machine';
  return [
    `Host ${alias}`,
    `  HostName ${host || '<node address>'}`,
    ...(port ? [`  Port ${port}`] : ['  # Port <ssh port shown after the machine starts>']),
    `  User ${user || '<image user>'}`,
    `  IdentityFile ~/.ssh/${file}`,
    '  IdentitiesOnly yes',
    '',
  ].join('\n');
}
