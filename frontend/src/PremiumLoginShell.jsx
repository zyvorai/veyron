/**
 * Centered sign-in composition on a dark aurora: the Veyron mark, a live control-plane status line (the public
 * /api/v1/health), the sign-in card, then the product story.
 */
import './login.css';
import { useEffect, useState } from 'react';
import { VeyronWordmark } from './VeyronMark.jsx';
import { api } from './api.js';

export function PremiumLoginShell({
  productName = 'Veyron',
  eyebrow = 'Veyron · Zyvor',
  heroTitle = 'Real VMs. One console.',
  heroLede,
  showHost = true,
  footer = null,
  children,
}) {
  const [health, setHealth] = useState({ state: 'checking' });
  useEffect(() => {
    let live = true;
    api
      .health()
      .then((h) => live && setHealth({ state: 'ok', version: h?.version, ctx: h?.cluster_context }))
      .catch(() => live && setHealth({ state: 'down' }));
    return () => {
      live = false;
    };
  }, []);
  const host = typeof window !== 'undefined' ? window.location.host || window.location.hostname : '';
  return (
    <div className="login-shell" data-theme="dark" data-testid="premium-login-shell">
      <div className="login-aurora" aria-hidden="true">
        <i /><i /><i />
      </div>
      <div className="login-info">
        <VeyronWordmark size={64} title={productName} />
        <p className="eyebrow">{eyebrow}</p>
        <h1>{heroTitle}</h1>
        {heroLede ? <p>{heroLede}</p> : null}
        <p className={`login-status login-status--${health.state}`} role="status">
          <span className="login-status-dot" aria-hidden="true" />
          {health.state === 'ok'
            ? `Control plane healthy${health.ctx ? ` · ${health.ctx}` : ''}`
            : health.state === 'down'
              ? 'Control plane unreachable'
              : 'Checking the control plane…'}
        </p>
        {showHost && host ? (
          <p className="login-host">
            Connecting to <code>{host}</code>
          </p>
        ) : null}
      </div>
      {children}
      {footer}
    </div>
  );
}

export function LoginError({ message }) {
  if (!message) return null;
  return (
    <p className="login-error" role="alert" aria-live="assertive">
      {message}
    </p>
  );
}
