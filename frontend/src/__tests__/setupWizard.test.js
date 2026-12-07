import { describe, it, expect } from 'vitest';
import {
  STEPS, stepIndex, resumeIndex, shouldShowSetup, nextIndex, prevIndex, canGoBack, canSkip, progressPercent,
  checksBlock, adminErrors, passwordStrength, normalizeCode, codeLooksComplete, formatCode, testTone,
} from '../setupWizard.js';

describe('wizard steps', () => {
  it('has the eight steps in the agreed order', () => {
    expect(STEPS.map((s) => s.title)).toEqual([
      'Welcome', 'Check this server', 'Your organisation', 'Create the admin', 'Backups',
      'First operating system', 'Create your first machine', 'Done',
    ]);
  });

  it('resumes where the server says', () => {
    expect(resumeIndex('organization')).toBe(stepIndex('organization'));
    expect(resumeIndex('admin')).toBe(stepIndex('admin'));
    expect(resumeIndex('backup')).toBe(stepIndex('backup'));
    expect(resumeIndex('finish')).toBe(stepIndex('image'));
    expect(resumeIndex('done')).toBe(stepIndex('done'));
    expect(resumeIndex(undefined)).toBe(0);
  });

  it('shows the wizard only for an explicit incomplete status', () => {
    expect(shouldShowSetup({ completed: false })).toBe(true);
    expect(shouldShowSetup({ completed: true })).toBe(false);
    expect(shouldShowSetup(null)).toBe(false);
    expect(shouldShowSetup({})).toBe(false);
  });

  it('steps over the admin screen once the account exists', () => {
    const org = stepIndex('organization');
    expect(nextIndex(org, {})).toBe(stepIndex('admin'));
    expect(nextIndex(org, { admin: true })).toBe(stepIndex('backup'));
    expect(prevIndex(stepIndex('backup'), { admin: true })).toBe(org);
    expect(prevIndex(stepIndex('backup'), {})).toBe(stepIndex('admin'));
    expect(nextIndex(STEPS.length - 1)).toBe(STEPS.length - 1);
    expect(prevIndex(0)).toBe(0);
  });

  it('Back and Skip only where safe', () => {
    expect(canGoBack(0)).toBe(false);
    expect(canGoBack(stepIndex('check'))).toBe(true);
    expect(canGoBack(stepIndex('backup'), { admin: true })).toBe(false);
    expect(canGoBack(stepIndex('backup'), {})).toBe(true);
    expect(canGoBack(stepIndex('done'))).toBe(false);
    expect(canSkip(stepIndex('admin'))).toBe(false);
    expect(canSkip(stepIndex('organization'))).toBe(true);
    expect(canSkip(stepIndex('backup'))).toBe(true);
  });

  it('progress runs from 0 to 100', () => {
    expect(progressPercent(0)).toBe(0);
    expect(progressPercent(STEPS.length - 1)).toBe(100);
    expect(progressPercent(99)).toBe(100);
  });

  it('red checks block, amber ones do not', () => {
    expect(checksBlock([{ status: 'ok' }, { status: 'warn' }])).toBe(false);
    expect(checksBlock([{ status: 'ok' }, { status: 'fail' }])).toBe(true);
    expect(checksBlock(undefined)).toBe(false);
  });
});

describe('admin form', () => {
  it('accepts a good account', () => {
    expect(adminErrors({ username: 'alice', password: 'correct horse', confirm: 'correct horse' })).toEqual({});
  });

  it('explains every problem in plain words', () => {
    const e = adminErrors({ username: '', password: 'abc', confirm: 'xyz' });
    expect(Object.keys(e)).toEqual(['username', 'password', 'confirm']);
    expect(e.password).toMatch(/8 characters/);
    expect(adminErrors({ username: 'a b', password: 'longenough', confirm: 'longenough' }).username).toMatch(/letters/);
    expect(adminErrors({ username: '.x', password: 'longenough', confirm: 'longenough' }).username).toMatch(/dot/);
    expect(adminErrors({ username: 'bob12345', password: 'BOB12345', confirm: 'BOB12345' }).password).toMatch(/same as the username/);
  });

  it('rates passwords', () => {
    expect(passwordStrength('').score).toBe(0);
    expect(passwordStrength('abc').label).toBe('Too short');
    expect(passwordStrength('abcdefgh').score).toBe(1);
    expect(passwordStrength('Abcdefgh1234!').label).toBe('Strong');
  });
});

describe('setup code', () => {
  it('is forgiving and groups as you type', () => {
    expect(normalizeCode('4f7k-92qd')).toBe('4F7K92QD');
    expect(codeLooksComplete('4f7k 92qd')).toBe(true);
    expect(codeLooksComplete('4F7K-92Q')).toBe(false);
    expect(formatCode('4f7k92')).toBe('4F7K-92');
    expect(formatCode('4F7K92QDXX')).toBe('4F7K-92QD');
    expect(formatCode('4F7')).toBe('4F7');
  });

  it('only a proven backup test is green', () => {
    expect(testTone('ok')).toBe('ok');
    expect(testTone('partial')).toBe('warn');
    expect(testTone('unverified')).toBe('warn');
    expect(testTone('failed')).toBe('fail');
  });
});
