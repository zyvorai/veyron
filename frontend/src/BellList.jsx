/** What is behind the bell's number: resources that need a look (each opens its page), then stored notifications. */
export function BellList({ attention, notifications, onOpen }) {
  const notes = notifications || [];
  return (
    <>
      <h4>Notifications</h4>
      {!attention.length && !notes.length && <div className="bell-empty">You’re all caught up.</div>}
      {attention.slice(0, 20).map((a) => (
        <button key={`${a.page}:${a.id}`} className="bell-item" onClick={() => onOpen(a.page, a.id)}>
          <b>{a.title}</b>
          <small>{a.detail ? `${a.detail} · Open` : 'Open'}</small>
        </button>
      ))}
      {attention.length > 20 && <div className="bell-empty">and {attention.length - 20} more.</div>}
      {notes.slice(0, 40).map((n) => (
        <button key={n.id} className="bell-item" onClick={() => (n.vm || n.resource) && onOpen('vms')}>
          <b>{n.title || n.severity || 'Notice'}</b>
          <small>{n.message || n.created_at || ''}</small>
        </button>
      ))}
    </>
  );
}
