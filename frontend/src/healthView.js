/** Pure helpers for the Health page. */

export const STATUS_ORDER = { fail: 0, warn: 1, ok: 2 };
export const STATUS_WORD = { ok: 'All good', warn: 'Worth a look', fail: 'Needs fixing' };

/** Worst problems first, otherwise keep the server's order. */
export const sortChecks = (checks) =>
  [...(checks || [])].sort((a, b) => (STATUS_ORDER[a.status] ?? 1) - (STATUS_ORDER[b.status] ?? 1));

/** One headline sentence for the top of the page. */
export function summarize(checks) {
  const list = checks || [];
  const fail = list.filter((c) => c.status === 'fail').length;
  const warn = list.filter((c) => c.status === 'warn').length;
  if (list.length === 0) return { tone: 'warn', headline: 'Checking your server…', fail, warn };
  if (fail > 0) {
    return { tone: 'fail', headline: fail === 1 ? 'One thing needs fixing.' : `${fail} things need fixing.`, fail, warn };
  }
  if (warn > 0) {
    return { tone: 'warn', headline: warn === 1 ? 'One thing is worth a look.' : `${warn} things are worth a look.`, fail, warn };
  }
  return { tone: 'ok', headline: 'Everything is healthy.', fail, warn };
}

/**
 * What to show after pressing a fix. Host fixes never "succeed": they hand back a command.
 * `res` is the API body; `err` an Error from a failed request.
 */
export function fixOutcome(res, err) {
  if (err) return { kind: 'error', message: err.message || 'That did not work.' };
  if (res?.command) return { kind: 'command', command: res.command, message: res.message };
  if (res?.ok) return { kind: 'done', message: res.message };
  return { kind: 'error', message: res?.message || 'That did not work.' };
}

/** Only admins may press a fix button that changes something; anyone may read a command. */
export const canPressFix = (role, fix) => !!fix && (fix.safe ? role === 'admin' : true);
