// A machine name is a Kubernetes DNS label: the same rule the server enforces.

const NAME_CHARS = /[^a-z0-9-]/g;

/** The one rule text, shown as the hint and in the error, so they cannot drift apart. */
export const NAME_RULE = 'Use only lowercase letters, numbers and hyphens';

/** Characters in `name` the server would reject, each once, in order of appearance. */
export function badNameChars(name) {
  return [...new Set(String(name ?? '').match(NAME_CHARS) || [])];
}

/** Why `name` cannot be used, in plain words; '' when it is fine. An empty name means "use the suggestion". */
export function machineNameError(name) {
  const n = String(name ?? '');
  if (!n) return '';
  const bad = badNameChars(n);
  if (bad.length) {
    const shown = bad.map((c) => (c === ' ' ? 'space' : /[A-Z]/.test(c) ? `capital ${c}` : `"${c}"`));
    return `${NAME_RULE}. Not allowed here: ${shown.join(', ')}.`;
  }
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
