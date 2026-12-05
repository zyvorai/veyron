import { useState } from 'react';
import { PASSWORD_COMMANDS } from './loginHelp.js';

function Command({ where, command }) {
  const [label, setLabel] = useState('Copy');
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(command);
      setLabel('Copied');
    } catch {
      setLabel('Select and copy');
    }
  };
  return (
    <div className="login-cmd">
      <span>{where}</span>
      <div>
        <code>{command}</code>
        <button type="button" className="login-copy" onClick={copy} aria-label={`${label}: ${where}`}>
          {label}
        </button>
      </div>
    </div>
  );
}

export function PasswordHelp() {
  return (
    <details className="login-help">
      <summary>Don’t have a password?</summary>
      <p>
        The user is <code>admin</code>. A default install generates a random password. With access to the cluster or
        host, read it:
      </p>
      {PASSWORD_COMMANDS.map((c) => (
        <Command key={c.where} {...c} />
      ))}
      <p>These are the default names; they differ for custom installs. Otherwise ask your Veyron administrator.</p>
    </details>
  );
}
