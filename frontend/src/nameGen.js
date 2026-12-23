// Readable machine names such as `web-tidal-fox`. Pure: the caller injects the rng and the taken names.

import { suggestMachineName } from './machineName.js';

export const ADJECTIVES = [
  'amber', 'azure', 'bold', 'brave', 'breezy', 'bright', 'brisk', 'calm', 'clever', 'cosmic',
  'crisp', 'dapper', 'eager', 'early', 'fancy', 'fleet', 'fluffy', 'gentle', 'glad', 'golden',
  'happy', 'hardy', 'honest', 'jolly', 'keen', 'kind', 'lively', 'lucky', 'lunar', 'mellow',
  'merry', 'mighty', 'misty', 'nimble', 'noble', 'plucky', 'polite', 'proud', 'quick', 'quiet',
  'rapid', 'royal', 'rustic', 'sandy', 'shiny', 'silent', 'silver', 'sleek', 'snowy', 'solar',
  'spry', 'steady', 'sunny', 'swift', 'tidal', 'tiny', 'vivid', 'warm', 'witty', 'zesty',
];

export const ANIMALS = [
  'badger', 'beaver', 'bison', 'camel', 'cat', 'cheetah', 'condor', 'cougar', 'crane', 'crow',
  'deer', 'dolphin', 'dove', 'eagle', 'egret', 'falcon', 'ferret', 'finch', 'fox', 'gecko',
  'gull', 'hare', 'hawk', 'heron', 'horse', 'ibis', 'jaguar', 'koala', 'lark', 'lemur',
  'lion', 'llama', 'lynx', 'marmot', 'moose', 'newt', 'ocelot', 'orca', 'otter', 'owl',
  'panda', 'parrot', 'pelican', 'pony', 'puffin', 'quail', 'rabbit', 'raven', 'robin', 'salmon',
  'seal', 'sparrow', 'squid', 'stork', 'swan', 'tiger', 'toucan', 'trout', 'turtle', 'whale',
];

const MAX_PREFIX = 20; // keeps prefix + two words (<= 8 chars each) + a fallback suffix well under 63
const TRIES = 20;

const pick = (list, rng) => list[Math.min(list.length - 1, Math.floor(rng() * list.length))];

/** A small deterministic rng (mulberry32) for a numeric seed, handy for tests and for stable re-rolls. */
export function seededRng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * `prefix-adjective-animal`, never one of `taken` (array, Set or anything iterable of names).
 * Retries a few draws, then appends a short numeric suffix until it is free.
 */
export function generateName({ prefix = '', taken = [], rng = Math.random } = {}) {
  const used = new Set(taken);
  const head = suggestMachineName(prefix).slice(0, MAX_PREFIX).replace(/-+$/, '');
  const build = () => [head, pick(ADJECTIVES, rng), pick(ANIMALS, rng)].filter(Boolean).join('-');
  let name = build();
  for (let i = 1; used.has(name) && i < TRIES; i += 1) name = build();
  const base = name;
  for (let n = 2; used.has(name); n += 1) name = `${base}-${n}`;
  return name;
}
