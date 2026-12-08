import { describe, expect, it } from 'vitest';
import { validateForm, normalizeField } from '../dialogCore.js';
import { retentionText, scheduleBody, scheduleFields } from '../backupSchedules.js';

const form = {
  target: 'default/web', every: '1d', full: '7d', daily: '7',
  endpoint: 'http://minio:9000', bucket: 'vm-backups', prefix: '', secret: 's3-backup', keySecret: '',
};
const fields = scheduleFields('default/web').map(normalizeField);

describe('backup schedules', () => {
  it('sends Secret names, never credentials, and omits empty options', () => {
    const body = scheduleBody(form);
    expect(body).toMatchObject({ namespace: 'default', vm_name: 'web', every: '1d', full_every: '7d', keep_daily: 7 });
    expect(body.s3).toEqual({ endpoint: 'http://minio:9000', bucket: 'vm-backups', credentials_secret: 's3-backup' });
    expect(JSON.parse(JSON.stringify(body))).not.toHaveProperty('encryption_key_secret');
    expect(fields.map((f) => f.name).join(' ')).not.toMatch(/password|accessKey/i);
  });

  it('refuses bad input and accepts the optional fields empty', () => {
    expect(validateForm(fields, form).ok).toBe(true);
    const bad = validateForm(fields, { ...form, every: 'daily', endpoint: 'http://u:p@minio', daily: '-1', secret: '' });
    expect(Object.keys(bad.errors).sort()).toEqual(['daily', 'endpoint', 'every', 'secret']);
  });

  it('describes retention', () => {
    expect(retentionText({ hourly: 0, daily: 7, monthly: 3 })).toBe('7 daily, 3 monthly');
    expect(retentionText({ hourly: 0, daily: 0, monthly: 0 })).toBe('every backup');
    expect(retentionText(undefined)).toBe('every backup');
  });
});
