import { describe, expect, it } from 'vitest';
import { daysText, describeSchedule, formatOffset, offsetOf, scheduleBody, scheduleFields } from '../powerSchedules.js';

describe('powerSchedules', () => {
  it('writes an offset as UTC±HH:MM', () => {
    expect(formatOffset(0)).toBe('UTC+00:00');
    expect(formatOffset(330)).toBe('UTC+05:30');
    expect(formatOffset(-300)).toBe('UTC-05:00');
  });
  it('turns the browser offset around: getTimezoneOffset is minutes west', () => {
    expect(offsetOf({ getTimezoneOffset: () => -330 })).toBe(330);
    expect(offsetOf({ getTimezoneOffset: () => 0 })).toBe(0);
  });
  it('names common day sets and lists the rest', () => {
    expect(daysText([0, 1, 2, 3, 4])).toBe('weekdays');
    expect(daysText([6, 5])).toBe('weekends');
    expect(daysText([0, 1, 2, 3, 4, 5, 6])).toBe('every day');
    expect(daysText([2, 0])).toBe('Mon, Wed');
  });
  it('describes a schedule in plain words', () => {
    const s = { action: 'stop', namespace: 'default', vm: 'web', days: [0, 1, 2, 3, 4], time: '19:00', utc_offset_minutes: 330 };
    expect(describeSchedule(s)).toBe('Stops default/web, weekdays at 19:00 (UTC+05:30)');
    expect(describeSchedule({ ...s, action: 'start' })).toMatch(/^Starts /);
  });
  it('builds the request body from the form', () => {
    expect(scheduleBody({ target: 'default/web', action: 'start', days: 'weekend', time: ' 07:30 ' }, -300)).toEqual({
      namespace: 'default', vm: 'web', action: 'start', days: [5, 6], time: '07:30', utc_offset_minutes: -300,
    });
  });
  it('checks the time field', () => {
    const t = scheduleFields([]).find((f) => f.name === 'time').validate;
    expect(t('07:30')).toBeNull();
    expect(t('7:30')).toBeNull();
    expect(t('24:00')).toMatch(/HH:MM/);
    expect(t('noon')).toMatch(/HH:MM/);
  });
});
