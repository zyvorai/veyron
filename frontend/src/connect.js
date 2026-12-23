// Pure view-models for "Connect to this machine": the ssh command, the ~/.ssh/config block, and whether the guest
// is ready for a login. Nothing here guesses; a part the API did not give stays unknown and is named as such.
import { forwardPort } from './ForwardAccess.jsx';
import { keyFileName, sshConfigBlock } from './sshKeygen.js';

/** The login user a template creates, from the templates list (`login_user`), or '' when it names none. */
export function templateLoginUser(templates, name) {
  const t = (templates || []).find((x) => x.name === name || x.id === name);
  return t?.loginUser || t?.login_user || '';
}

/** The address of a node by name, from `GET /nodes` rows (`address` is its InternalIP), or ''. */
export function nodeAddress(nodes, nodeName) {
  if (!nodeName) return '';
  const n = (nodes || []).find((x) => (x.name || x.metadata?.name) === nodeName);
  return n?.address || '';
}

/**
 * Everything the Connect section shows.
 * @param name     machine name
 * @param expose   GET .../expose body (forward: node, ports, ssh_user)
 * @param created  the create response (ssh_port, ssh_user), when just created
 * @param nodes    GET /nodes rows
 * @param user     the template's login user, as a last resort
 */
export function connectModel({ name, expose, created, nodes, user, keyFile }) {
  const c = created?.data ?? created ?? {};
  const port = forwardPort(expose) || Number(c.ssh_port) || null;
  const login = expose?.ssh_user || c.ssh_user || user || '';
  const nodeName = expose?.node || '';
  const host = nodeAddress(nodes, nodeName);
  const missing = [];
  if (!port) missing.push('port');
  if (!host) missing.push('address');
  if (!login) missing.push('user');
  const notes = [];
  if (!port) notes.push('This machine has no SSH port forward from its node, so there is no port to show. Check the Network tab for how it is reachable.');
  if (port && !host) {
    notes.push(
      nodeName
        ? `The address of node ${nodeName} is not known to Veyron (the node reports no InternalIP). Use the address you reach that node on.`
        : 'The node this machine runs on is not known yet, so its address is not known. It appears once the machine is scheduled.',
    );
  }
  if (!login) notes.push('The login user is not known for this image. Use the user the image documents.');
  const complete = missing.length === 0;
  const target = `${login || '<user>'}@${host || '<node address>'}`;
  const sshCommand = `ssh${port ? ` -p ${port}` : ' -p <port>'} ${target}`;
  const configBlock = sshConfigBlock({ machine: name, file: keyFile || keyFileName(name), user: login, host, port });
  return { port, user: login, host, nodeName, complete, missing, notes, sshCommand, configBlock };
}

/** Minutes after which "still waiting" turns into "something may be wrong". */
export const WAIT_LIMIT_MS = 10 * 60 * 1000;

/**
 * Whether the guest is ready for a login, from `GET .../guest/status`.
 * The only signal is the guest agent: cloud-init starts it in its last step, after ssh keys are installed, so an
 * answering agent means the guest has booted and finished cloud-init. No answer is not proof of failure.
 * @returns {{kind: 'ready'|'waiting'|'late'|'nosignal'|'unknown'|'off', text: string}|null}
 */
export function guestReadiness({ status, guest, waitedMs = 0 }) {
  if (status !== 'Running') return null;
  if (!guest) return { kind: 'unknown', text: 'Could not read the guest status, so Veyron cannot tell whether the guest is ready for a login.' };
  if (guest.connected || guest.guest_agent_connected) {
    return { kind: 'ready', text: 'The guest agent is answering, so the guest has booted and cloud-init has run to its last step. SSH should accept your key.' };
  }
  if (guest.agent_enabled === false) {
    return { kind: 'nosignal', text: 'The guest agent is turned off for this machine, so Veyron cannot tell when the guest is ready. If SSH is refused, wait a minute or open the console.' };
  }
  if (waitedMs >= WAIT_LIMIT_MS) {
    return { kind: 'late', text: `The guest agent still has not answered after ${Math.round(waitedMs / 60000)} minutes. Cloud-init may have failed, or the agent could not be installed (no network, or custom user-data replaced the template's). Open the console to look.` };
  }
  return { kind: 'waiting', text: 'Running, but the guest has not reported in yet. Cloud-init is probably still setting it up, so SSH may refuse your key for a few minutes.' };
}
