import { useEffect, useState } from 'react';
import { api } from './api.js';
import { ssoButtonLabel, ssoLoginUrl } from './identity.js';

/** "Sign in with <provider>", shown only when the server has single sign-on configured. */
export function SsoButton() {
  const [config, setConfig] = useState(null);
  useEffect(() => {
    let live = true;
    api.ssoConfig().then((c) => live && setConfig(c)).catch(() => {});
    return () => { live = false; };
  }, []);
  if (!config?.enabled) return null;
  return (
    <a className="btn secondary sso-btn" href={ssoLoginUrl(config)} data-testid="sso-button">
      {ssoButtonLabel(config)}
    </a>
  );
}
