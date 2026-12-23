import { describe, expect, it } from 'vitest';
import { catalogBody, catalogFields, customBody, customFields, parseEnv, serviceText } from '../apps.js';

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
});
