// Scheduled power: start or stop a machine at a set time on chosen weekdays. Times are in a fixed offset from UTC,
// the one this browser has now, so a schedule does not follow daylight saving.

export const DAY_SETS = {
  all: { label: 'Every day', days: [0, 1, 2, 3, 4, 5, 6] },
  weekdays: { label: 'Weekdays (Mon to Fri)', days: [0, 1, 2, 3, 4] },
  weekend: { label: 'Weekends (Sat and Sun)', days: [5, 6] },
};
const NAMES = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

export const SCHEDULE_NOTE =
  'Starts or stops a machine at a set time, to switch off what nobody uses overnight and at weekends. The time is in this '
  + 'browser’s current time zone, as a fixed offset from UTC: it does not follow daylight saving, so edit it when the '
  + 'clocks change. A time missed because Veyron was restarting runs up to ten minutes late, and not after that.';

export function formatOffset(minutes) {
  const sign = minutes < 0 ? '-' : '+';
  const a = Math.abs(minutes);
  return `UTC${sign}${String(Math.floor(a / 60)).padStart(2, '0')}:${String(a % 60).padStart(2, '0')}`;
}

/** Minutes east of UTC for a Date (the reverse of getTimezoneOffset). */
export const offsetOf = (date) => (date.getTimezoneOffset() === 0 ? 0 : -date.getTimezoneOffset());

export function daysText(days) {
  const d = [...days].sort((a, b) => a - b).join();
  for (const s of Object.values(DAY_SETS)) if (s.days.join() === d) return s.label.replace(/ \(.*\)/, '').toLowerCase();
  return [...days].sort((a, b) => a - b).map((i) => NAMES[i]).join(', ');
}

export function describeSchedule(s) {
  const verb = s.action === 'stop' ? 'Stops' : 'Starts';
  return `${verb} ${s.namespace}/${s.vm}, ${daysText(s.days)} at ${s.time} (${formatOffset(s.utc_offset_minutes)})`;
}

export function scheduleFields(machineOptions) {
  return [
    { name: 'target', label: 'Which machine?', options: machineOptions },
    { name: 'action', label: 'What should happen?', defaultValue: 'stop', options: [{ value: 'stop', label: 'Stop it' }, { value: 'start', label: 'Start it' }] },
    { name: 'days', label: 'On which days?', defaultValue: 'weekdays', options: Object.entries(DAY_SETS).map(([value, s]) => ({ value, label: s.label })) },
    { name: 'time', label: 'At what time? (HH:MM, 24 hours)', defaultValue: '19:00', validate: (v) => (/^([01]?\d|2[0-3]):[0-5]\d$/.test(String(v).trim()) ? null : 'Use HH:MM, for example 07:30') },
  ];
}

export function scheduleBody(form, offsetMinutes) {
  const [namespace, vm] = String(form.target || '').split('/');
  return {
    namespace,
    vm,
    action: form.action,
    days: (DAY_SETS[form.days] || DAY_SETS.weekdays).days,
    time: String(form.time).trim(),
    utc_offset_minutes: offsetMinutes,
  };
}

export const machineChoices = (machines) => [
  { value: '', label: 'Choose a machine…' },
  ...machines.map((m) => ({ value: m, label: m })),
];
