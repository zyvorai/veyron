// A small cloud-config builder for the create form.
//
// Everything is built as a JS object and serialised with the `yaml` library, never by gluing field text into a
// string, so a value such as "x\nruncmd: [rm -rf /]" stays one quoted scalar. The server merges the result with the
// template's own cloud-init (list keys append, other keys override), see `templates::merge_cloud_init`.
import { isMap, isSeq, parseDocument, stringify } from 'yaml';
import { parseSshKeys, sshKeyError } from './access.js';

export const HEADER = '#cloud-config';
const HEADER_RE = /^#cloud-config[ \t]*(\r?\n|$)/;
const HOST_RE = /^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$/;
const TZ_RE = /^[A-Za-z0-9_+-]+(\/[A-Za-z0-9_+-]+){0,2}$/;
const USER_RE = /^[a-z_][a-z0-9_-]{0,31}$/;
const MODE_RE = /^0?[0-7]{3,4}$/;

export const emptyFields = () => ({
  hostname: '',
  timezone: '',
  packages: '',
  update: false,
  upgrade: false,
  users: [],
  files: [],
  commands: '',
});

export const newUser = () => ({ name: '', sudo: false, keys: true });
export const newFile = () => ({ path: '', content: '', mode: '0644' });

/** Names from a comma or line separated list, blanks dropped, duplicates removed. */
export function splitList(text) {
  return [...new Set(String(text || '').split(/[\n,]/).map((s) => s.trim()).filter(Boolean))];
}

/** Lines, one per entry, blanks dropped (commands may contain commas, so they only split on lines). */
export function splitLines(text) {
  return String(text || '').split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
}

/**
 * Presets only add to the fields (so they stay visible and editable). Just nginx is offered: its package name and
 * `systemctl` unit are identical on every supported distro. Docker and unattended upgrades differ per distro
 * (get.docker.com vs distro packages, unattended-upgrades vs dnf-automatic), so they are left out.
 */
export const PRESETS = [
  { id: 'nginx', label: 'Install nginx', packages: ['nginx'], commands: ['systemctl enable --now nginx'] },
];

export function applyPreset(fields, id) {
  const p = PRESETS.find((x) => x.id === id);
  if (!p) return fields;
  return {
    ...fields,
    packages: splitList(`${fields.packages},${p.packages.join(',')}`).join('\n'),
    commands: splitLines(`${fields.commands}\n${p.commands.join('\n')}`).filter((c, i, a) => a.indexOf(c) === i).join('\n'),
  };
}

/** One message per problem in the fields; an empty list means they can be turned into YAML. */
export function fieldProblems(f) {
  const out = [];
  if (f.hostname.trim() && !HOST_RE.test(f.hostname.trim())) out.push('Hostname: letters, digits, dots and hyphens only.');
  if (f.timezone.trim() && !TZ_RE.test(f.timezone.trim())) out.push('Timezone: use a name like Europe/Berlin or UTC.');
  f.users.forEach((u, i) => {
    if (u.name.trim() && !USER_RE.test(u.name.trim())) out.push(`User ${i + 1}: use a lowercase Linux name such as "deploy".`);
  });
  f.files.forEach((x, i) => {
    if (!x.path.trim() && !x.content) return;
    if (!/^\/[^\0]+$/.test(x.path.trim())) out.push(`File ${i + 1}: the path must be absolute, like /etc/motd.`);
    if (!MODE_RE.test(String(x.mode).trim())) out.push(`File ${i + 1}: mode must be octal, like 0644.`);
  });
  return out;
}

/** The cloud-config object for the fields. `keys` are the form's SSH public keys, offered to extra users. */
export function fieldsToObject(f, keys = []) {
  const o = {};
  if (f.hostname.trim()) o.hostname = f.hostname.trim();
  if (f.timezone.trim()) o.timezone = f.timezone.trim();
  if (f.update) o.package_update = true;
  if (f.upgrade) o.package_upgrade = true;
  const packages = splitList(f.packages);
  if (packages.length) o.packages = packages;
  const users = f.users.filter((u) => u.name.trim());
  if (users.length) {
    // Listing `users` replaces the image's default user unless `default` is kept in front.
    o.users = [
      'default',
      ...users.map((u) => ({
        name: u.name.trim(),
        shell: '/bin/bash',
        ...(u.sudo ? { sudo: 'ALL=(ALL) NOPASSWD:ALL' } : {}),
        ...(u.keys && keys.length ? { ssh_authorized_keys: keys } : {}),
      })),
    ];
  }
  const files = f.files.filter((x) => x.path.trim());
  if (files.length) {
    o.write_files = files.map((x) => ({ path: x.path.trim(), permissions: String(x.mode).trim() || '0644', content: x.content }));
  }
  const commands = splitLines(f.commands);
  if (commands.length) o.runcmd = commands;
  return o;
}

/** `#cloud-config` text for the fields, or '' when they are all empty. */
export function buildCloudConfig(f, keys = []) {
  const o = fieldsToObject(f, keys);
  if (!Object.keys(o).length) return '';
  return `${HEADER}\n${stringify(o, { lineWidth: 0 })}`;
}

/**
 * Check pasted or edited text. `{ error, warnings }`: error is '' when the text is empty (no custom cloud-config) or a
 * `#cloud-config` YAML mapping that cloud-init can take.
 */
export function validateCloudConfig(text) {
  const t = String(text ?? '');
  if (!t.trim()) return { error: '', warnings: [] };
  if (!HEADER_RE.test(t)) return { error: 'The first line must be exactly #cloud-config.', warnings: [] };
  const doc = parseDocument(t, { prettyErrors: false });
  if (doc.errors.length) {
    const e = doc.errors[0];
    const at = e.linePos?.[0] ? ` (line ${e.linePos[0].line})` : '';
    return { error: `Not valid YAML${at}: ${e.message.split('\n')[0]}`, warnings: [] };
  }
  if (doc.contents !== null && !isMap(doc.contents)) {
    return { error: 'The cloud-config must be a YAML mapping of keys, such as "packages:" and "runcmd:".', warnings: [] };
  }
  const keys = doc.contents?.get('ssh_authorized_keys', true);
  if (keys && !isSeq(keys) && !(keys.value === null)) {
    return { error: 'ssh_authorized_keys must be a list of public keys.', warnings: [] };
  }
  return { error: '', warnings: secretWarnings(t) };
}

/** Warnings for text that looks like a secret. The cloud-config is stored in the Machine spec in the clear. */
export function secretWarnings(text) {
  const t = String(text || '');
  const hit =
    /(^|[\s-])(passwd|password|plain_text_passwd|hashed_passwd)\s*:/m.test(t) ||
    /\bchpasswd\b/.test(t) ||
    /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(t);
  return hit
    ? ['This looks like it contains a password or private key. The cloud-config is stored in the Machine spec and can be read by anyone with read access to it. Use SSH keys instead.']
    : [];
}

/** True for empty text or a header with no keys: nothing worth sending. */
function isBlank(text) {
  if (!String(text ?? '').trim()) return true;
  const doc = parseDocument(text);
  return !doc.errors.length && (doc.contents === null || (isMap(doc.contents) && doc.contents.items.length === 0));
}

/**
 * The single `cloud_init` string for the create body: the generated or pasted cloud-config plus the form's SSH keys.
 * Keys land in the top-level `ssh_authorized_keys` (the default user) once each; keys already there are kept and not
 * repeated. Comments and layout of the user's text survive. Returns undefined when there is nothing to send.
 * An invalid cloud-config is returned unchanged (the form blocks Create before that).
 */
export function mergeCloudConfig(config, keysText) {
  const keys = sshKeyError(keysText) ? [] : parseSshKeys(keysText);
  const text = String(config ?? '');
  const blank = isBlank(text);
  if (blank && !keys.length) return undefined;
  if (blank) return `${HEADER}\nssh_authorized_keys:\n${keys.map((k) => `  - ${JSON.stringify(k)}`).join('\n')}\n`;
  const withNl = text.endsWith('\n') ? text : `${text}\n`;
  if (!keys.length || validateCloudConfig(text).error) return withNl;
  const doc = parseDocument(text);
  if (!doc.contents) doc.contents = doc.createNode({});
  let seq = doc.contents.get('ssh_authorized_keys', true);
  if (!isSeq(seq)) {
    seq = doc.createNode([]);
    doc.contents.set('ssh_authorized_keys', seq);
  }
  const have = new Set(seq.items.map((i) => String(i?.value ?? i)));
  const added = [...new Set(keys)].filter((k) => !have.has(k));
  if (!added.length) return withNl;
  for (const k of added) seq.add(doc.createNode(k));
  return doc.toString({ lineWidth: 0 }).replace(/^(?!#cloud-config)/, `${HEADER}\n`);
}
