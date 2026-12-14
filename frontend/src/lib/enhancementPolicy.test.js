import assert from 'node:assert/strict';
import test from 'node:test';
import { needsConfirmation, shouldAutoEnhance, defaultGroupChoice } from './enhancementPolicy.js';

test('configured tags auto-confirm new cards without enabling global auto-approval', () => {
  const tagged = { source: 'pending', skip_confirmation: true };
  const ordinary = { source: 'pending', skip_confirmation: false };
  assert.equal(shouldAutoEnhance(tagged, false), true);
  assert.equal(needsConfirmation(tagged, false), false);
  assert.equal(shouldAutoEnhance(ordinary, false), false);
  assert.equal(needsConfirmation(ordinary, false), true);
  assert.equal(shouldAutoEnhance(ordinary, true), true);
});

test('a failed enhancement always requires deliberate retry', () => {
  const retry = { source: 'retry', skip_confirmation: true };
  assert.equal(shouldAutoEnhance(retry, false), false);
  assert.equal(shouldAutoEnhance(retry, true), false);
  assert.equal(needsConfirmation(retry, true), true);
});

test('applying server defaults can open confirmation without sending a second enhancement', () => {
  const applied = { source: 'defaults_applied' };
  assert.equal(shouldAutoEnhance(applied, true), false);
  assert.equal(shouldAutoEnhance(applied, false), false);
  assert.equal(needsConfirmation(applied, false), true);
  assert.equal(needsConfirmation(applied, true), false);
});

test('manual duplicate selection takes precedence over both automatic confirmation modes', () => {
  const prompt = { auto_merge: false, candidates: [{ note_id: 7 }, { note_id: 12 }], order: 'back', overwrite: true, delete_duplicate: false };
  const card = { source: 'pending', skip_confirmation: true, grouping: prompt };
  assert.equal(shouldAutoEnhance(card, true), false);
  assert.equal(needsConfirmation(card, false), true);
  assert.equal(defaultGroupChoice(prompt), null);
  prompt.auto_merge = true;
  assert.equal(shouldAutoEnhance(card, true), true);
  assert.deepEqual(defaultGroupChoice(prompt), { target_note_id: 7, order: 'back', overwrite: true, delete_duplicate: false });
});
