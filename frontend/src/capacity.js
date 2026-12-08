// Which machine sizes the hosts can take. Advisory only: Kairon's scheduler decides, and the
// create API does not check host capacity. Same filter as its scheduler: allocatable minus the
// sizes of machines assigned to the host that are meant to be on.
import { parseBytes } from './instanceTypes.js';

const GIB = 1024 ** 3;
const OFF = new Set(['Stopped', 'Halted', 'Succeeded', 'Hibernated']);

const cores = (q) => {
  const s = String(q ?? '').trim();
  return s.endsWith('m') ? Number(s.slice(0, -1)) / 1000 : s ? Number(s) : NaN;
};
const gib = (bytes) => `${Math.floor((Math.max(0, bytes) / GIB) * 10) / 10} GiB`;
const vcpu = (n) => `${Math.floor(Math.max(0, n) * 10) / 10} vCPU`;

/** Per host that can take machines: allocatable and unassigned CPU and memory. [] when unknown. */
export function hostRoom(nodes, vms) {
  return (nodes || [])
    .filter((n) => n.status === 'Ready' && !n.unschedulable)
    .map((n) => {
      const on = (vms || []).filter((v) => v.node === n.name && !OFF.has(v.status));
      const sum = (f) => on.reduce((a, v) => a + (f(v) || 0), 0);
      const cpu = cores(n.cpu_allocatable);
      const mem = parseBytes(n.memory_allocatable);
      return { cpu, mem, freeCpu: cpu - sum((v) => cores(v.cpu)), freeMem: mem - sum((v) => parseBytes(v.memory)) };
    })
    .filter((h) => Number.isFinite(h.cpu) && Number.isFinite(h.mem));
}

/** `never`: bigger than any host. `now`: does not fit what is unassigned today. */
export function sizeFit(room, cpus, memory) {
  const need = parseBytes(memory);
  if (!room?.length || !cpus || !Number.isFinite(need)) return { level: 'ok', why: '' };
  const fits = (c, m) => room.some((h) => cpus <= h[c] && need <= h[m]);
  const best = (k) => Math.max(...room.map((h) => h[k]));
  const asks = `Needs ${cpus} vCPU and ${gib(need)}`;
  if (!fits('cpu', 'mem')) {
    return { level: 'never', why: `${asks}; the largest host can give machines ${vcpu(best('cpu'))} and ${gib(best('mem'))}.` };
  }
  if (!fits('freeCpu', 'freeMem')) {
    return {
      level: 'now',
      why: `${asks}; at most ${vcpu(best('freeCpu'))} and ${gib(best('freeMem'))} are unassigned on a host, so it may stay Pending until room is freed.`,
    };
  }
  return { level: 'ok', why: '' };
}
