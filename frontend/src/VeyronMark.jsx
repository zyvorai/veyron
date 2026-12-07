/**
 * The Veyron mark: a "V" whose cup holds one lit square, the VM. Unlike the Zyvor "Z" it is the product's own.
 * Ids are per instance so several marks on one page never share a gradient.
 */
import { useId } from 'react';

export function VeyronMark({ size = 40, glow = false, title = 'Veyron', className = '' }) {
  const uid = useId().replace(/:/g, '');
  const g = `vm-g-${uid}`;
  const t = `vm-t-${uid}`;
  return (
    <svg
      className={`veyron-mark${glow ? ' veyron-mark--glow' : ''} ${className}`.trim()}
      width={size}
      height={size}
      viewBox="0 0 64 64"
      role="img"
      aria-label={title}
    >
      <defs>
        <linearGradient id={g} x1="10" y1="10" x2="54" y2="54" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#2dd4bf" />
          <stop offset="0.55" stopColor="#38bdf8" />
          <stop offset="1" stopColor="#818cf8" />
        </linearGradient>
        <linearGradient id={t} x1="0" y1="0" x2="0" y2="64" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#0f1b2d" />
          <stop offset="1" stopColor="#070d18" />
        </linearGradient>
      </defs>
      <rect x="1.5" y="1.5" width="61" height="61" rx="16" fill={`url(#${t})`} stroke={`url(#${g})`} strokeWidth="1.5" strokeOpacity="0.55" />
      <path d="M17 18 L32 47 L47 18" fill="none" stroke={`url(#${g})`} strokeWidth="6.5" strokeLinecap="round" strokeLinejoin="round" />
      <rect className="veyron-mark-vm" x="27.5" y="17" width="9" height="9" rx="2.2" fill="#e8fbff" />
    </svg>
  );
}

export function VeyronWordmark({ size = 56, title = 'Veyron' }) {
  return (
    <span className="veyron-lockup">
      <VeyronMark size={size} glow title={title} />
      <span className="veyron-wordmark">Veyron</span>
    </span>
  );
}
