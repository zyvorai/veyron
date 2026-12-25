import { describe, expect, it } from 'vitest';
import { catalogBody, catalogFields, durationText, expiryText, customBody, customFields, parseEnv, serviceText, openUrl, accessNote, updateBlock, clampTail, driftBadge } from '../apps.js';

const pg = { id: 'postgres', storage: { default_size: '10Gi', mount_path: '/var/lib/postgresql' } };

describe('app catalog forms', () => {
  it('parses environment text and names the bad entry', () => {
    expect(parseEnv('A=1, B=two=2\nC=').env).toEqual({ A: '1', B: 'two=2', C: '' });
    expect(parseEnv('').env).toEqual({});
    expect(parseEnv('nope').error).toContain('KEY=value');
    expect(parseEnv('1BAD=x').error).toContain('not a valid');
  });

  it('builds a catalog body and only sends storage when it was changed', () => {
    const f = catalogFields(pg);
    expect(f.map((x) => x.name)).toEqual(['name', 'namespace', 'expose', 'storage']);
    expect(catalogBody(pg, { name: ' db ', namespace: 'shop', expose: 'cluster', storage: '10Gi' })).toEqual({ app: 'postgres', name: 'db', namespace: 'shop', expose: 'cluster' });
    expect(catalogBody(pg, { name: 'db', namespace: 'shop', expose: 'nodeport', storage: '50Gi' }).storage).toBe('50Gi');
    expect(catalogFields({ id: 'nginx' }).map((x) => x.name)).not.toContain('storage');
  });

  it('validates a custom image like the API: a tag or digest is required, no URL', () => {
    const image = customFields().find((x) => x.name === 'image');
    for (const ok of ['nginx:1.30', 'ghcr.io/acme/web:2.1', 'registry.example.com:5000/team/app:v3', 'busybox@sha256:' + 'a'.repeat(64)]) expect(image.validate(ok), ok).toBeNull();
    for (const bad of ['nginx', 'https://x/y:1', 'ghcr.io/a/b', 'a b:1', '']) expect(image.validate(bad), bad).not.toBeNull();
    for (const n of ['port', 'env', 'storage', 'mount_path']) expect(customFields().find((x) => x.name === n).required, n).toBe(false);
  });

  it('builds a custom body: no port means no Service, defaults are left out', () => {
    expect(customBody({ name: 'web', namespace: 'default', image: 'nginx:1.30', port: '80', replicas: '1', env: 'A=1', storage: '', expose: 'cluster' })).toEqual({ name: 'web', namespace: 'default', image: 'nginx:1.30', expose: 'cluster', port: 80, env: { A: '1' } });
    const job = customBody({ name: 'job', namespace: 'default', image: 'busybox:1.37', port: '', replicas: '3', expose: 'cluster' });
    expect(job.expose).toBe('none');
    expect(job.replicas).toBe(3);
    expect(job).not.toHaveProperty('port');
    expect(customBody({ name: 'd', namespace: 'x', image: 'a:1', port: '1', storage: '5Gi', mount_path: '/data' })).toMatchObject({ storage: '5Gi', mount_path: '/data' });
  });

  it('describes a service in one line', () => {
    expect(serviceText(null)).toBe('none');
    expect(serviceText({ type: 'ClusterIP', port: 5432 })).toBe('ClusterIP :5432');
    expect(serviceText({ type: 'NodePort', port: 8080, node_port: 31000 })).toBe('NodePort 31000 → 8080');
  });

  it('opens only a real URL, preferring an external one, and explains when there is none', () => {
    const both = { access: { urls: [{ url: 'http://10.0.0.2:31000', scope: 'internal' }, { url: 'http://203.0.113.5:31000', scope: 'external' }], note: null } };
    expect(openUrl(both)).toBe('http://203.0.113.5:31000');
    expect(accessNote(both)).toBe('');
    const none = { access: { urls: [], note: 'ClusterIP only: reachable inside the cluster, not from outside.' } };
    expect(openUrl(none)).toBeNull();
    expect(accessNote(none)).toContain('ClusterIP only');
    expect(openUrl({})).toBeNull();
    expect(accessNote({})).toBe('No externally reachable address.');
  });

  it('blocks update for a digest-pinned image and clamps the log tail', () => {
    expect(updateBlock({ image_pinned: true })).toContain('Pinned by digest');
    expect(updateBlock({ image_pinned: false })).toBe('');
    expect(clampTail(0)).toBe(1);
    expect(clampTail(99999)).toBe(1000);
    expect(clampTail('x')).toBe(200);
    expect(clampTail(50)).toBe(50);
  });

  it('shows drift as a badge, names fields only and never guesses from a missing report', () => {
    expect(driftBadge({ drift: { status: 'in-sync', differences: [] } }).label).toBe('in sync');
    const d = driftBadge({ drift: { status: 'drifted', differences: [{ field: 'env.API_TOKEN', change: 'changed' }, { field: 'image', change: 'changed' }] } });
    expect(d.label).toBe('drifted');
    expect(d.title).toContain('env.API_TOKEN (changed), image (changed)');
    expect(d.title).toContain('Values are not shown');
    for (const app of [{}, { drift: null }, { drift: { status: 'unknown', note: 'No applied hash' } }, { drift: { status: 'weird' } }]) {
      expect(driftBadge(app).label).toBe('unknown');
    }
    expect(driftBadge({ drift: { status: 'unknown', note: 'No applied hash' } }).title).toBe('No applied hash');
  });
});

describe('keep for', () => {
  it('is offered only when asked for, defaults to keeping, and only sends a chosen time', () => {
    expect(catalogFields(pg).map((x) => x.name)).not.toContain('keep_for');
    const field = catalogFields(pg, { canExpire: true }).at(-1);
    expect([field.name, field.defaultValue]).toEqual(['keep_for', '']);
    expect(customFields({ canExpire: true }).at(-1).name).toBe('keep_for');
    const f = { name: 'db', namespace: 'shop' };
    expect(catalogBody(pg, f)).not.toHaveProperty('keep_for_hours');
    expect(catalogBody(pg, { ...f, keep_for: '8' }).keep_for_hours).toBe(8);
    expect(customBody({ ...f, image: 'a:1', keep_for: '2' }).keep_for_hours).toBe(2);
  });

  it('says what will happen and when', () => {
    const now = Date.parse('2026-12-25T10:00:00Z');
    const app = (on_expiry, at, replicas = 1) => ({ replicas, expiry: { expires_at: at, on_expiry } });
    expect(expiryText({}, now)).toBe('');
    expect(expiryText(app('remove', '2026-12-25T11:30:00Z'), now)).toBe('Removed in 1 h 30 min');
    expect(expiryText(app('stop', '2026-12-25T10:45:00Z'), now)).toBe('Stops in 45 min');
    expect(expiryText(app('none', '2026-12-25T12:00:00Z'), now)).toBe('Expires in 2 h');
    expect(expiryText(app('stop', '2026-12-25T09:00:00Z', 0), now)).toBe('Expired, stopped');
    expect(expiryText(app('remove', '2026-12-25T09:00:00Z'), now)).toBe('Expired, removal pending');
    expect(expiryText(app('none', 'soon'), now)).toBe('unknown');
    expect(durationText(20)).toBe('under a minute');
  });
});
