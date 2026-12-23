import { useState } from 'react';
import { createCliCommand, createCurlCommand } from './createCommand.js';

/** Two buttons under the create summary: copy the form as a `veyron create` command or a curl call. */
export function CopyCommand({ values, instanceSize }) {
  const [done, setDone] = useState('');
  const copy = (id, text) => {
    navigator.clipboard?.writeText(text).then(() => setDone(id), () => setDone('failed'));
  };
  return (
    <div className="create-keygen" aria-label="Copy as command">
      <button type="button" className="btn sm secondary" onClick={() => copy('cli', createCliCommand(values, instanceSize))}>
        {done === 'cli' ? 'Copied' : 'Copy as veyron command'}
      </button>
      <button type="button" className="btn sm secondary" onClick={() => copy('curl', createCurlCommand(values))}>
        {done === 'curl' ? 'Copied' : 'Copy as curl'}
      </button>
      {done === 'failed' && <small className="ops-hint create-key-err" role="alert">The browser blocked copying.</small>}
    </div>
  );
}
