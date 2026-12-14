import { useEffect, useRef, useState } from 'react';
import { Search, Bell, Sun, Moon, Monitor, Plus, Menu, X, LogOut, Settings, Sparkles } from 'lucide-react';
import { NAV, RES_META, CHAPTER_ICONS, pageLabel } from './resources.js';
import zyvorLogomark from './assets/zyvor-logomark.svg';
import { nextTheme } from './theme.js';
import { VeyronMark } from './VeyronMark.jsx';

const OPEN_DELAY_MS = 120;
const CLOSE_DELAY_MS = 450;

export function ZyvorMark({ size = 22 }) {
  return <img src={zyvorLogomark} width={size} height={size} alt="" aria-hidden className="gn-mark" />;
}

/** apple.com-style global navigation: frosted bar, hover mega-menus, mobile sheet. */
export function GlobalNav({
  page, go, data, theme, onToggleTheme, onSetTheme, onSearch, onAi, onBell, alerts, healthOk, loading, canCreate, onCreate, user, onLogout,
}) {
  const [openGroup, setOpenGroup] = useState(null);
  const [mobile, setMobile] = useState(false);
  const [account, setAccount] = useState(false);
  const accountRef = useRef(null);
  const avatarRef = useRef(null);
  const openTimer = useRef(null);
  const closeTimer = useRef(null);
  const navRef = useRef(null);
  const triggerRefs = useRef({});

  const clearTimers = () => {
    clearTimeout(openTimer.current);
    clearTimeout(closeTimer.current);
  };
  const scheduleOpen = (g) => {
    clearTimers();
    openTimer.current = setTimeout(() => setOpenGroup(g), OPEN_DELAY_MS);
  };
  const scheduleClose = () => {
    clearTimers();
    closeTimer.current = setTimeout(() => setOpenGroup(null), CLOSE_DELAY_MS);
  };
  useEffect(() => () => clearTimers(), []);

  // A route change (palette, link, back button) always closes any open menu.
  useEffect(() => {
    clearTimers();
    setOpenGroup(null);
    setMobile(false);
    setAccount(false);
  }, [page]);

  useEffect(() => {
    if (!openGroup && !mobile && !account) return undefined;
    const onKey = (e) => {
      if (e.key !== 'Escape') return;
      const g = openGroup;
      setOpenGroup(null);
      setMobile(false);
      if (g) triggerRefs.current[g]?.focus();
      if (account) {
        setAccount(false);
        avatarRef.current?.focus();
      }
    };
    const onDown = (e) => {
      if (navRef.current && !navRef.current.contains(e.target)) setOpenGroup(null);
      if (accountRef.current && !accountRef.current.contains(e.target)) setAccount(false);
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('mousedown', onDown);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('mousedown', onDown);
    };
  }, [openGroup, mobile, account]);

  const pick = (id) => {
    clearTimers();
    setOpenGroup(null);
    setMobile(false);
    go(id);
  };

  const displayName = user?.display_name || user?.username || 'Signed in';
  const initial = displayName.charAt(0).toUpperCase();
  const role = user?.role || 'readonly';
  const closeAccount = (then) => () => {
    setAccount(false);
    then?.();
  };

  return (
    <nav className={`gn${openGroup ? ' gn--open' : ''}`} aria-label="Global" ref={navRef}>
      <div className="gn-inner">
        <button type="button" className="gn-brand" onClick={() => pick('mission')} aria-label="Veyron home">
          <VeyronMark size={26} title="" />
          <span>Veyron</span>
        </button>

        <div className="gn-links">
          {NAV.map((g) =>
            g.page ? (
              <button
                key={g.g}
                type="button"
                className={page === g.page ? 'active' : ''}
                aria-current={page === g.page ? 'page' : undefined}
                onClick={() => pick(g.page)}
              >
                {g.g}
              </button>
            ) : (
              <div key={g.g} className="gn-group" onMouseEnter={() => scheduleOpen(g.g)} onMouseLeave={scheduleClose}>
                <button
                  type="button"
                  ref={(el) => {
                    triggerRefs.current[g.g] = el;
                  }}
                  className={`${g.items.some(([id]) => id === page) ? 'active' : ''}${openGroup === g.g ? ' open' : ''}`}
                  aria-haspopup="true"
                  aria-expanded={openGroup === g.g}
                  onClick={() => setOpenGroup((cur) => (cur === g.g ? null : g.g))}
                >
                  {g.g}
                </button>
              </div>
            ),
          )}
        </div>

        <div className="gn-actions">
          <button type="button" className="gn-search" onClick={onSearch} title="Search (⌘K)" aria-label="Search">
            <Search size={14} />
            <span>Search</span>
            <kbd>⌘K</kbd>
          </button>
          {onAi && (
            <button type="button" className="gn-icon gn-ai" onClick={onAi} title="Veyron AI (⌘J)" aria-label="Veyron AI">
              <Sparkles size={15} />
            </button>
          )}
          <span className={`gn-live${healthOk ? '' : ' warn'}`} title={healthOk ? 'API healthy' : 'API not responding reliably'}>
            <i />
            {loading ? 'Syncing' : healthOk ? 'Live' : 'Degraded'}
          </span>
          <button
            type="button"
            className="gn-icon"
            onClick={(e) => {
              e.stopPropagation();
              onBell();
            }}
            title="Notifications"
            aria-label="Notifications"
          >
            <Bell size={15} />
            {alerts > 0 && <span className="gn-badge">{alerts > 99 ? '99+' : alerts}</span>}
          </button>
          <button
            type="button"
            className="gn-icon gn-theme"
            onClick={onToggleTheme}
            title={`Theme: ${theme}. Click for ${nextTheme(theme)}.`}
            aria-label={`Theme: ${theme}. Switch to ${nextTheme(theme)}`}
          >
            {theme === 'dark' ? <Moon size={15} /> : theme === 'light' ? <Sun size={15} /> : <Monitor size={15} />}
          </button>
          {canCreate && (
            <button type="button" className="gn-new" onClick={onCreate}>
              <Plus size={14} />
              New
            </button>
          )}
          <div className="gn-account-wrap" ref={accountRef}>
            <button
              type="button"
              ref={avatarRef}
              className="gn-avatar"
              aria-haspopup="menu"
              aria-expanded={account}
              aria-label={`Account: ${displayName}`}
              onClick={() => {
                setOpenGroup(null);
                setAccount((a) => !a);
              }}
            >
              {initial}
            </button>
            {account && (
              <div className="gn-account" role="menu" aria-label="Account">
                <div className="gn-account-head">
                  <span className="gn-avatar lg" aria-hidden>
                    {initial}
                  </span>
                  <div>
                    <b>{displayName}</b>
                    {user?.username && user.username !== displayName && <small>{user.username}</small>}
                    <span className="gn-role" data-role={role}>
                      {role}
                    </span>
                  </div>
                </div>
                <div className="gn-account-row">
                  <span>Appearance</span>
                  <div className="gn-seg" role="group" aria-label="Theme">
                    {[['dark', Moon, 'Dark'], ['light', Sun, 'Light'], ['system', Monitor, 'Auto']].map(([t, I, label]) => (
                      <button
                        key={t}
                        type="button"
                        role="menuitemradio"
                        aria-checked={theme === t}
                        onClick={() => onSetTheme(t)}
                      >
                        <I size={13} />
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
                <button type="button" role="menuitem" className="gn-account-item" onClick={closeAccount(() => pick('settings'))}>
                  <Settings size={15} /> Settings
                </button>
                <hr />
                <button type="button" role="menuitem" className="gn-account-item" onClick={closeAccount(onLogout)}>
                  <LogOut size={15} /> Sign out
                </button>
              </div>
            )}
          </div>
          <button
            type="button"
            className="gn-icon gn-burger"
            onClick={() => setMobile((m) => !m)}
            aria-label="Menu"
            aria-expanded={mobile}
          >
            {mobile ? <X size={17} /> : <Menu size={17} />}
          </button>
        </div>
      </div>

      {NAV.filter((g) => !g.page).map((g) => (
        <div
          key={g.g}
          className={`gn-mega${openGroup === g.g ? ' open' : ''}`}
          data-tone={g.tone}
          role="region"
          aria-label={g.g}
          onMouseEnter={() => scheduleOpen(g.g)}
          onMouseLeave={scheduleClose}
        >
          <div className="gn-mega-inner">
            <p className="gn-mega-eyebrow">{g.g}</p>
            <div className="gn-mega-grid">
              {g.items.map(([id, , blurb], i) => {
                const I = RES_META[id]?.I || CHAPTER_ICONS[id];
                const n = data[id]?.rows?.length;
                return (
                  <button
                    key={id}
                    type="button"
                    style={{ '--i': i }}
                    className={page === id ? 'active' : ''}
                    aria-current={page === id ? 'page' : undefined}
                    onClick={() => pick(id)}
                  >
                    <span className="gn-mega-label">
                      {I && <I size={16} strokeWidth={1.9} />}
                      {pageLabel(id)}
                      {n > 0 && <small>{n}</small>}
                    </span>
                    <span className="gn-mega-blurb">{blurb}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      ))}
      <div className={`gn-scrim${openGroup ? ' on' : ''}`} aria-hidden />

      {mobile && (
        <div className="gn-sheet">
          {NAV.map((g) => (
            <section key={g.g}>
              <p className="gn-mega-eyebrow">{g.g}</p>
              {g.items.map(([id]) => (
                <button key={id} type="button" className={page === id ? 'active' : ''} onClick={() => pick(id)}>
                  {pageLabel(id)}
                </button>
              ))}
            </section>
          ))}
          <section>
            <p className="gn-mega-eyebrow">
              Signed in as {displayName} · {role}
            </p>
            <button type="button" onClick={onLogout}>
              <LogOut size={16} /> Sign out
            </button>
          </section>
        </div>
      )}
    </nav>
  );
}
