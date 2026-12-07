/**
 * Close a popup on a press outside `getEl()` or on Escape. Escape is consumed so it does not also
 * close whatever holds the popup. Returns the cleanup.
 */
export function watchDismiss(doc, getEl, close) {
  const onDown = (e) => {
    const el = getEl();
    if (el && !el.contains(e.target)) close();
  };
  const onKey = (e) => {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    close();
  };
  doc.addEventListener('mousedown', onDown, true);
  doc.addEventListener('keydown', onKey, true);
  return () => {
    doc.removeEventListener('mousedown', onDown, true);
    doc.removeEventListener('keydown', onKey, true);
  };
}
