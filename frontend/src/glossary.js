/**
 * One place that turns infrastructure jargon into the words a non-technical person uses.
 * Real names stay available behind an "Advanced" switch: `term(word, { advanced: true })`.
 */
export const GLOSSARY = {
  namespace: 'Project',
  namespaces: 'Projects',
  pvc: 'Disk',
  pvcs: 'Disks',
  'persistent volume claim': 'Disk',
  'persistent volume': 'Disk',
  pod: 'Program',
  pods: 'Programs',
  node: 'Server',
  nodes: 'Servers',
  cluster: 'Environment',
  vm: 'Machine',
  vms: 'Machines',
  'virtual machine': 'Machine',
  'virtual machines': 'Machines',
  snapshot: 'Restore point',
  snapshots: 'Restore points',
  crashloopbackoff: 'Keeps stopping and restarting',
  crd: 'Add-on type',
  token: 'Access key',
  relay: 'Console link',
  'node relay': 'Console link',
  kvm: 'Virtualization',
  s3: 'Cloud storage (S3)',
  nfs: 'Network storage (NFS)',
  secret: 'Saved secret',
  configmap: 'Saved setting',
  deployment: 'Service',
  operator: 'Helper service',
};

const lookup = (word) => GLOSSARY[String(word || '').trim().toLowerCase()];

/** Plain word for a technical term; falls back to the input when unknown. */
export function term(word, { advanced = false } = {}) {
  if (advanced) return word;
  return lookup(word) || word;
}

const escapeRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const KEYS = Object.keys(GLOSSARY).sort((a, b) => b.length - a.length);
const RE = new RegExp(`\\b(${KEYS.map(escapeRe).join('|')})\\b`, 'gi');

// Names of real things: renaming a word inside them makes them unsearchable ("restore point-controller").
const NAMES = [
  /\bCSI (?:driver with )?(?:volume )?snapshot(?:s| support)?\b/i,
  /\bsnapshot[ -](?:controller|CRDs?|class(?:es)?|add-ons)\b/i,
  /\bexternal snapshotter\b/i,
  // Anything hyphenated, dotted, slashed or underscored: component, resource, host and file names, commands.
  /[A-Za-z0-9]*(?:[-_./][A-Za-z0-9]+)+/,
];
const NAME_RE = new RegExp(`(${NAMES.map((r) => r.source).join('|')})`, 'gi');

const rewrite = (part) =>
  part.replace(RE, (m) => {
    const out = lookup(m);
    if (!out) return m;
    return m[0] === m[0].toUpperCase() ? out : out.charAt(0).toLowerCase() + out.slice(1);
  });

/** Rewrite a sentence, keeping the capital letter of each replaced word and leaving names alone. */
export function plain(text, { advanced = false } = {}) {
  if (advanced || !text) return text || '';
  // The capture group puts the protected names at the odd positions.
  return String(text)
    .split(NAME_RE)
    .map((part, i) => (i % 2 ? part : rewrite(part)))
    .join('');
}
