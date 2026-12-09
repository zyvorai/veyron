/** Key presses that type `text` into a machine's screen. The VNC console has no clipboard channel into most guests,
 *  so pasting means typing. Printable ASCII, newline (Return) and tab only: anything else is counted as skipped
 *  rather than sent as the wrong key. */
export const MAX_TYPED = 2000;

export function typedKeys(text) {
  const keys = [];
  let skipped = 0;
  for (const ch of String(text ?? '').slice(0, MAX_TYPED)) {
    const c = ch.codePointAt(0);
    if (c >= 0x20 && c <= 0x7e) keys.push(c);
    else if (ch === '\n') keys.push(0xff0d);
    else if (ch === '\t') keys.push(0xff09);
    else if (ch !== '\r') skipped += 1;
  }
  const cut = Math.max(0, [...String(text ?? '')].length - MAX_TYPED);
  return { keys, skipped, cut };
}
