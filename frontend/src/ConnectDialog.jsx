// Shown after a machine is created: how to log in, and a link to its console.
import { ConnectPanel } from './ConnectPanel.jsx';

export function ConnectDialog({ created, templates, template, keyFile, onOpenConsole, onClose }) {
  return (
    <div className="scrim" onClick={onClose}>
      <div className="sheet" role="dialog" aria-modal="true" aria-label={`Connect to ${created.name}`} onClick={(e) => e.stopPropagation()}>
        <div className="sheet-h">{created.name} created</div>
        <div className="sheet-b">
          <ConnectPanel
            ns={created.namespace}
            name={created.name}
            status={created.started ? 'Running' : 'Stopped'}
            created={created.result}
            templates={templates}
            template={template}
            keyFile={keyFile}
            onOpenConsole={onOpenConsole}
          />
        </div>
        <div className="sheet-f">
          <a className="btn" href={`#/vm/${encodeURIComponent(created.namespace)}/${encodeURIComponent(created.name)}`} onClick={onClose}>Open machine page</a>
          <button className="btn primary" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>
  );
}
