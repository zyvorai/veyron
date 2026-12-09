// A browser WebSocket cannot read the HTTP error behind a failed upgrade, so when the screen never
// connects the only thing the user sees is "closed". Veyron's Health checks already know whether the
// console link is set up; use their plain-English text instead of guessing that the VM is not running.

/** The `console_link` problem as one sentence, or '' when the link is fine or unknown. */
export function consoleLinkProblem(checks) {
  const list = Array.isArray(checks) ? checks : checks?.checks;
  const c = (list || []).find((x) => x && x.id === 'console_link');
  if (!c || c.status === 'ok') return '';
  return String(c.plain_english || '').trim();
}
