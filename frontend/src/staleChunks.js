// After an upgrade, an open tab still asks for the old build's lazy chunks. Vite
// reports that as vite:preloadError; reload once to pick up the new build.
const KEY = 'veyron.reloadedForChunk';
const AGAIN_AFTER_MS = 60_000;

export function reloadOnStaleChunk(win = window) {
  win.addEventListener('vite:preloadError', (event) => {
    const last = Number(win.sessionStorage.getItem(KEY) || 0);
    // A chunk that is really missing must not reload the page forever.
    if (Date.now() - last < AGAIN_AFTER_MS) return;
    win.sessionStorage.setItem(KEY, String(Date.now()));
    event.preventDefault();
    win.location.reload();
  });
}
