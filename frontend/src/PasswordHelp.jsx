import { useId, useState } from 'react';
import {
  ADMIN_USER, CREDENTIALS_FILE, READ_PASSWORD_COMMAND, RESET_PASSWORD_COMMAND, PACKAGED_COMMAND,
} from './loginHelp.js';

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
      <div>
        <code>{command}</code>
        <button type="button" className="login-copy" onClick={copy} aria-label={`${label}: ${where}`}>
          {label}
        </button>
      </div>
    </div>
  );
}

// "Where is my password?" disclosure under the sign-in form. Plain steps, no secret values.
export function PasswordHelp() {
  const [open, setOpen] = useState(false);
  return <PasswordHelpView open={open} onToggle={() => setOpen((v) => !v)} />;
}

export function PasswordHelpView({ open, onToggle }) {
  const panelId = useId();
  return (
    <div className="login-help">
      <button
        type="button"
        className="login-help-toggle"
        aria-expanded={open}
        aria-controls={panelId}
        onClick={onToggle}
      >
        Where is my password?
      </button>
      <div id={panelId} role="region" aria-label="Where is my password?" hidden={!open}>
        <p>
          The username is <code>{ADMIN_USER}</code>.
        </p>
        <ol className="login-help-steps">
          <li>
            <b>Just installed it?</b> The installer showed the password at the end and saved it on the server in{' '}
            <code>{CREDENTIALS_FILE}</code>. On a brand-new install, the setup screen that opens first also lets you
            choose your own admin password.
          </li>
          <li>
            <b>Otherwise,</b> an administrator can read it by running this one line on the server:
            <Command where="Read the admin password" command={READ_PASSWORD_COMMAND} />
          </li>
          <li>
            <b>Forgot it?</b> Run this on the server. It sets a new random password and shows it once:
            <Command where="Reset the admin password" command={RESET_PASSWORD_COMMAND} />
          </li>
        </ol>
        <p className="login-help-note">
          Installed from the packaged binary instead? Run <code>{PACKAGED_COMMAND}</code> in its folder. Names differ
          for custom installs; ask your Veyron administrator.
        </p>
      </div>
    </div>
  );
}
