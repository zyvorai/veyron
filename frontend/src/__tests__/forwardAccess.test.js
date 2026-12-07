import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ForwardAccess, forwardPort, sshForwardCommand } from '../ForwardAccess.jsx';

const fwd = {
  enabled: true,
  service_type: 'HostPort',
  node: 'kairon-1',
  ports: [{ port: 2223, target_port: 22, node_port: 2223 }],
};

describe('forward-backed access', () => {
  it('detects HostPort only', () => {
    expect(forwardPort(fwd)).toBe(2223);
    expect(forwardPort({ enabled: true, service_type: 'ClusterIP', ports: [] })).toBeNull();
    expect(forwardPort(null)).toBeNull();
  });

  it('builds the ssh command only when the node is known', () => {
    expect(sshForwardCommand(fwd)).toBe('ssh -p 2223 <user>@kairon-1');
    expect(sshForwardCommand({ ...fwd, node: '' })).toBe('');
    expect(sshForwardCommand({ ...fwd, ssh_user: 'ubuntu' })).toBe('ssh -p 2223 ubuntu@kairon-1');
  });

  it('renders a muted label with the command instead of a button', () => {
    const html = renderToStaticMarkup(createElement(ForwardAccess, { info: fwd, ssh: true }));
    expect(html).toContain('Forwarded on node port 2223 (set at creation)');
    expect(html).toContain('ssh -p 2223');
    expect(html).not.toContain('<button');
  });
});
