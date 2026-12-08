/**
 * Firing alerts as issues, not events. A single cause (a pod that could not schedule while its predecessor still held
 * the host port) fires one alert per pod, so Mission Control used to say "18 things need a look" for one thing.
 * Alerts are grouped by name + source; each group becomes one row carrying how many alerts it stands for.
 * Warnings about different Kairon objects are different issues, and their rows name the object.
 */
export function groupFiringAlerts(rows) {
  const groups = new Map();
  for (const a of rows || []) {
    if (/resolved/i.test(String(a.status || ''))) continue;
    const own = String(a.objectKind || '').startsWith('Machine') ? a.objectName : '';
    const key = `${a.name || 'Alert'}|${a.source || ''}|${own ? `${a.ns}/${own}` : ''}`;
    const g = groups.get(key) || { ...a, count: 0, latest: a.fired_at || '' };
    g.count += 1;
    if ((a.fired_at || '') > g.latest) {
      g.latest = a.fired_at;
      g.message = a.message;
    }
    groups.set(key, g);
  }
  return [...groups.values()].map((g) => ({
    ...g,
    id: g.id,
    name: [g.name, String(g.objectKind || '').startsWith('Machine') ? `· ${g.objectName}` : '', g.count > 1 ? `×${g.count}` : '']
      .filter(Boolean)
      .join(' '),
    why: String(g.message || g.name).slice(0, 120),
  }));
}
