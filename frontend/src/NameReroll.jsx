import { useMemo, useState } from 'react';
import { generateName, seededRng } from './nameGen.js';

/** Suggested machine name that follows `prefix` and can be re-rolled; `taken` are names already in use. */
export function useSuggestedName(prefix, taken) {
  const [roll, setRoll] = useState(() => Math.floor(Math.random() * 2 ** 32));
  const key = (taken || []).join('|');
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const name = useMemo(() => generateName({ prefix, taken, rng: seededRng(roll) }), [prefix, key, roll]);
  return [name, () => setRoll(Math.floor(Math.random() * 2 ** 32))];
}

export function NameReroll({ onClick, disabled }) {
  return (
    <button type="button" className="btn sm secondary" onClick={onClick} disabled={disabled}
      title={disabled ? 'Clear the name field to get a suggestion' : 'Suggest a different name'}>
      Another name
    </button>
  );
}
