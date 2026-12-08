// A machine name is a Kubernetes DNS label: the same rule the server enforces.

/** Why `name` cannot be used, in plain words; '' when it is fine. An empty name means "use the suggestion". */
export function machineNameError(name) {
  const n = String(name ?? '');
  if (!n) return '';
  if (/[^a-z0-9-]/.test(n)) return 'Use only lowercase letters, numbers and hyphens: no capitals, spaces or underscores.';
  if (n.startsWith('-') || n.endsWith('-')) return 'Start and end the name with a letter or number.';
  if (n.length > 63) return `Use 63 characters or fewer (this is ${n.length}).`;
  return '';
}

/** The nearest usable name to what was typed, or '' when nothing is left. */
export function suggestMachineName(name) {
  return String(name ?? '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+/, '')
    .slice(0, 63)
    .replace(/-+$/, '');
}
