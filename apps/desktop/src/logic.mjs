import { validLanguageTag } from './i18n-core.mjs';

/** Keep at most 100 previous cursor positions after a successful page load. */
export function pageForward(previous, current) {
  return [...previous.slice(-99), current];
}

export function pageBackward(previous) {
  return previous.slice(0, -1);
}

/** Reuse an operation ID while its outcome remains uncertain. */
export function requestId(pending, text, makeId) {
  const existing = pending.get(text);
  if (existing !== undefined) return existing;
  const id = makeId();
  pending.set(text, id);
  return id;
}

const DEFINITIVE_CHAT_CODES = ['QUOTA_EXCEEDED', 'PROVIDER_UNAVAILABLE', 'CANCELLED'];

/** Return the provider message when a chat turn definitively failed, so a fresh request may be sent; otherwise null. */
export function definitiveChatFailure(error) {
  const text = String(error instanceof Error ? error.message : error);
  const code = DEFINITIVE_CHAT_CODES.find((candidate) => text.startsWith(`${candidate}: `));
  return code === undefined ? null : text.slice(code.length + 2);
}

/** A late response may only update the view that requested it. */
export function isCurrent(sequence, latest, view, activeView) {
  return sequence === latest && view === activeView;
}

export function providerInfo(provider) {
  switch (provider) {
    case 'mock': return { id: provider, name: 'Mock', notice: '' };
    case 'openrouter': return { id: provider, name: 'OpenRouter', notice: 'Chat sends your message, recent messages, and profile preferences to OpenRouter.' };
    case 'ovh': return { id: provider, name: 'OVHcloud', notice: 'Chat sends your message, recent messages, and profile preferences to OVHcloud. Anonymous usage is rate-limited per IP and model.' };
    case 'claude': return { id: provider, name: 'Claude CLI', notice: 'Chat sends your message, recent messages, and profile preferences to Anthropic through your signed-in claude CLI, in text-only mode.' };
    default: return null;
  }
}

/** Normalize the optional profile name before it crosses the IPC boundary. */
export function preferredNameValue(value) {
  if (typeof value !== 'string') return null;
  const normalized = value.trim();
  return normalized.length ? normalized : null;
}

/** Keep desktop preference values inside the daemon's accepted profile contract. */
export function normalizeProfile(name, language, tone) {
  return {
    preferred_name: preferredNameValue(name),
    language: language === 'auto' || validLanguageTag(language) ? language : 'auto',
    tone: ['warm', 'playful', 'direct'].includes(tone) ? tone : 'warm',
  };
}

