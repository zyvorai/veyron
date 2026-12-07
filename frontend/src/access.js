/**
 * Login access for a new VM. A cloud image has no password and no user you know, so without a key the machine boots
 * and shows a login prompt nobody can pass. The key goes in as cloud-init user-data; the API merges it with the
 * template's own user-data.
 */
const KEY_RE = /^(ssh-(ed25519|rsa|dss)|ecdsa-sha2-nistp(256|384|521)|sk-(ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com)\s+[A-Za-z0-9+/=]+(\s+\S.*)?$/;

/** Public keys from pasted text: one per line, blank lines and # comments ignored. */
export function parseSshKeys(text) {
  return String(text || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith('#'));
}

/** An error message for the first line that is not a public key, or '' when all are (or none were given). */
export function sshKeyError(text) {
  const bad = parseSshKeys(text).find((l) => !KEY_RE.test(l));
  if (!bad) return '';
  if (/PRIVATE KEY/.test(bad)) return 'That is a private key. Paste the public key (the .pub file).';
  return 'Each line must be a public key such as "ssh-ed25519 AAAA… you@host".';
}

/** cloud-config user-data that authorizes the keys for the image's default user, or undefined for none. */
export function accessCloudInit(text) {
  const keys = parseSshKeys(text);
  if (!keys.length || sshKeyError(text)) return undefined;
  return `#cloud-config\nssh_authorized_keys:\n${keys.map((k) => `  - ${JSON.stringify(k)}`).join('\n')}\n`;
}

/** Toast text for a created VM that got an SSH port forward (NAT machines), or '' when it did not. */
export function sshForwardHint(created) {
  const d = created?.data ?? created;
  const port = Number(d?.ssh_port);
  if (!port) return '';
  const user = d?.ssh_user;
  return user ? `SSH: ssh -p ${port} ${user}@<node>` : `SSH forwarded on node port ${port}`;
}

/** The template a new machine starts on: Ubuntu 24.04 when offered, otherwise the first one. */
export function preferredTemplate(templates) {
  const list = templates || [];
  return (list.find((t) => /^ubuntu-?24(\.04)?/i.test(t.name)) || list.find((t) => /ubuntu/i.test(t.name)) || list[0])?.name || '';
}
