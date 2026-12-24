import { describe, expect, it } from 'vitest';
import { flagText, reviewItems, reviewNote } from '../accessReview.js';

const review = {
  summary: { active_keys: 3, flagged_keys: 2, users: 2, flagged_users: 1, by_flag: {} },
  keys: [
    { id: 'k1', name: 'ci', role: 'admin', scopes: [], age_days: 300, expires_at: null, flags: ['full_admin', 'no_expiry', 'long_lived'] },
    { id: 'k2', name: 'deploy', role: 'write', scopes: ['prod'], age_days: 5, expires_at: '2027-03-01T00:00:00+00:00', flags: [] },
    { id: 'k3', name: 'nolimit', role: 'write', scopes: ['a', 'b'], age_days: 9, expires_at: null, flags: ['no_expiry'] },
  ],
  users: [
    { username: 'alice', role: 'admin', mfa: 'none', flags: ['admin_no_mfa'] },
    { username: 'bob', role: 'write', mfa: 'enrolled', flags: [] },
  ],
};

describe('access review rows', () => {
  it('lists only flagged keys and users, keys first, in the order given', () => {
    expect(reviewItems(review).map((r) => r.key)).toEqual(['key:k1', 'key:k3', 'user:alice']);
  });

  it('says what is wrong in plain words with the numbers a reviewer needs', () => {
    const [ci, nolimit, alice] = reviewItems(review);
    expect(ci.title).toBe('Key ci');
    expect(ci.sub).toContain('all namespaces');
    expect(ci.sub).toContain('300 days old');
    expect(ci.sub).toContain('no expiry');
    expect(ci.sub).toContain('Admin on every namespace and route group');
    expect(nolimit.sub).toContain('namespaces a, b');
    expect(alice.sub).toBe('admin · second factor: none — Admin without a second factor');
  });

  it('shows an expiry date when the key has one', () => {
    const k = { ...review.keys[1], flags: ['long_lived'] };
    expect(reviewItems({ keys: [k], users: [] })[0].sub).toContain('expires 2027-03-01');
  });

  it('handles a missing review and an empty one', () => {
    expect(reviewItems(null)).toEqual([]);
    expect(reviewItems({ keys: [], users: [] })).toEqual([]);
    expect(reviewNote(null)).toBe('');
  });

  it('summarises, with singular and plural, and states what it cannot know', () => {
    const n = reviewNote(review);
    expect(n).toContain('3 active keys and 2 local users: 3 need a look.');
    expect(n).toContain('does not record when a key was last used');
    expect(n).toContain('SCIM or SSO');
    expect(reviewNote({ summary: { active_keys: 1, flagged_keys: 0, users: 1, flagged_users: 0 } })).toContain('1 active key and 1 local user: nothing flagged.');
    expect(reviewNote({ summary: { active_keys: 1, flagged_keys: 1, users: 0, flagged_users: 0 } })).toContain('1 needs a look.');
  });

  it('falls back to the raw flag name for a flag it does not know', () => {
    expect(flagText('full_admin')).toMatch(/Admin/);
    expect(flagText('something_new')).toBe('something_new');
  });
});
