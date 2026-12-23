// Random passwords for the Apps deploy form, made in the browser.
//
// The alphabet is safe in shells, URLs and env files: letters and digits (without the look-alikes 0 O 1 l I) plus `-` and `_`.
// No quote, backslash, $, space, #, `=`, `%` or `.`. The first character is always a letter or digit, so the value never
// looks like a command-line option. Characters are drawn by rejection sampling: no modulo bias.

export const SECRET_LENGTHS = [16, 24, 32];
export const DEFAULT_SECRET_LENGTH = 24;

const ALNUM = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789';
export const SECRET_ALPHABET = `${ALNUM}-_`;

/** The browser's CSPRNG. Tests pass their own source. */
export const browserRandom = (n) => crypto.getRandomValues(new Uint8Array(n));

/** One uniformly random index below `size` (size <= 256), by rejection sampling over bytes from `rand`. */
function pick(size, rand) {
  const limit = 256 - (256 % size);
  for (;;) {
    const bytes = rand(16);
    for (const b of bytes) if (b < limit) return b % size;
  }
}

/** A password of `length` characters (16, 24 or 32; anything else is refused). `rand(n)` returns n random bytes. */
export function generateSecret(length = DEFAULT_SECRET_LENGTH, rand = browserRandom) {
  if (!SECRET_LENGTHS.includes(length)) throw new Error('length must be 16, 24 or 32');
  let out = ALNUM[pick(ALNUM.length, rand)];
  while (out.length < length) out += SECRET_ALPHABET[pick(SECRET_ALPHABET.length, rand)];
  return out;
}

/**
 * Whether Deploy may go ahead. `secrets` is `{ KEY: { value, copied, saved } }` for the passwords the user generated;
 * every one must have been copied or ticked as saved first, like the SSH key.
 */
export function secretsGate(secrets) {
  const open = Object.entries(secrets || {}).filter(([, s]) => s && s.value && !(s.copied || s.saved));
  return open.length ? `Copy the generated ${open.map(([k]) => k).join(', ')} or tick "I saved this" first.` : '';
}

/** The `secret_env` object for the request, from the generated values only. */
export function secretEnv(secrets) {
  return Object.fromEntries(Object.entries(secrets || {}).filter(([, s]) => s && s.value).map(([k, s]) => [k, s.value]));
}

export const SECRET_SHOWN_ONCE = 'Shown once: it is stored in a Kubernetes Secret and not shown again. The Apps API never returns secret values, so this page cannot show it later.';
