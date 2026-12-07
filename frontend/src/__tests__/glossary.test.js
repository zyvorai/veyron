import { describe, it, expect } from 'vitest';
import { term, plain } from '../glossary.js';

describe('glossary', () => {
  it('translates single terms and keeps unknown ones', () => {
    expect(term('namespace')).toBe('Project');
    expect(term('PVC')).toBe('Disk');
    expect(term('widget')).toBe('widget');
    expect(term('namespace', { advanced: true })).toBe('namespace');
  });

  it('rewrites sentences and keeps capitalisation', () => {
    expect(plain('Create it in a namespace with a pvc.')).toBe('Create it in a project with a disk.');
    expect(plain('Namespaces are listed.')).toBe('Projects are listed.');
    expect(plain('The operator is in CrashLoopBackOff')).toBe('The helper service is in Keeps stopping and restarting');
  });

  it('prefers the longest phrase and respects word boundaries', () => {
    expect(plain('A persistent volume claim')).toBe('A disk');
    expect(plain('podcast nodes')).toBe('podcast servers');
  });

  it('is a no-op in advanced mode and for empty input', () => {
    expect(plain('namespace', { advanced: true })).toBe('namespace');
    expect(plain('')).toBe('');
    expect(plain(undefined)).toBe('');
  });
});
