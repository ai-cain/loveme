import test from 'node:test';
import assert from 'node:assert/strict';
import { isCurrent, pageBackward, pageForward, requestId, definitiveChatFailure, providerInfo, preferredNameValue, normalizeProfile } from '../src/logic.mjs';

test('provider status identifies remote data transfer and fails closed on unknown values', () => {
  assert.deepEqual(providerInfo('mock'), { id: 'mock', name: 'Mock', notice: '' });
  assert.match(providerInfo('openrouter').notice, /recent messages, and profile preferences.*OpenRouter/);
  assert.match(providerInfo('ovh').notice, /recent messages, and profile preferences.*OVHcloud/);
  assert.equal(providerInfo('openrouter').id, 'openrouter');
  assert.equal(providerInfo('ovh').id, 'ovh');
  assert.match(providerInfo('claude').notice, /Anthropic.*claude CLI.*text-only/);
  assert.equal(providerInfo('unexpected'), null);
  assert.equal(providerInfo(undefined), null);
});

test('preferred name values are trimmed and an empty value clears the profile', () => {
  assert.equal(preferredNameValue('  Alex  '), 'Alex');
  assert.equal(preferredNameValue('   '), null);
  assert.equal(preferredNameValue(null), null);
});

test('profile preferences are normalized to the daemon contract', () => {
  assert.deepEqual(normalizeProfile('  Alex  ', 'es', 'playful'), {
    preferred_name: 'Alex', language: 'es', tone: 'playful',
  });
  assert.deepEqual(normalizeProfile('', 'pt-BR', 'hostile'), {
    preferred_name: null, language: 'pt-BR', tone: 'warm',
  });
  assert.equal(normalizeProfile('', 'not a tag', 'warm').language, 'auto');
});

test('only the latest response for the active view can update state', () => {
  assert.equal(isCurrent(4, 4, 'chat', 'chat'), true);
  assert.equal(isCurrent(3, 4, 'chat', 'chat'), false);
  assert.equal(isCurrent(4, 4, 'chat', 'tasks'), false);
});

test('page stack preserves navigation order and stays bounded', () => {
  let pages = [];
  for (let cursor = 0; cursor < 110; cursor += 1) pages = pageForward(pages, cursor);
  assert.equal(pages.length, 100);
  assert.equal(pages[0], 10);
  assert.equal(pages.at(-1), 109);
  assert.equal(pageBackward(pages).at(-1), 108);
  assert.deepEqual(pageBackward([]), []);
});

test('retry reuses its id, different operations get fresh ids', () => {
  const pending = new Map();
  let sequence = 0;
  const makeId = () => `request-${++sequence}`;
  assert.equal(requestId(pending, 'first', makeId), 'request-1');
  assert.equal(requestId(pending, 'second', makeId), 'request-2');
  assert.equal(requestId(pending, 'first', makeId), 'request-1');
  pending.delete('first');
  assert.equal(requestId(pending, 'first', makeId), 'request-3');
});

test('definitive chat failures expose the provider error and allow a fresh request', () => {
  assert.equal(definitiveChatFailure('QUOTA_EXCEEDED: Provider rate limit reached'), 'Provider rate limit reached');
  assert.equal(definitiveChatFailure(new Error('PROVIDER_UNAVAILABLE: Check the provider API key')), 'Check the provider API key');
  assert.equal(definitiveChatFailure('CANCELLED: Chat request cancelled'), 'Chat request cancelled');
});

test('uncertain chat outcomes keep the same request ID', () => {
  assert.equal(definitiveChatFailure('INTERNAL: Unable to persist chat response'), null);
  assert.equal(definitiveChatFailure('CONFLICT: Request ID was already used or has an uncertain result'), null);
  assert.equal(definitiveChatFailure('connection reset'), null);
});
