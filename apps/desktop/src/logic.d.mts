export function pageForward(previous: number[], current: number): number[];
export function pageBackward(previous: number[]): number[];
export function requestId(pending: Map<string, string>, text: string, makeId: () => string): string;
export function definitiveChatFailure(error: unknown): string | null;
export function isCurrent(sequence: number, latest: number, view: string, activeView: string): boolean;
export function providerInfo(provider: unknown): { id: string; name: string; notice: string } | null;
export function preferredNameValue(value: unknown): string | null;
export function normalizeProfile(name: unknown, language: unknown, tone: unknown): {
  preferred_name: string | null;
  language: 'auto' | 'en' | 'es';
  tone: 'warm' | 'playful' | 'direct';
};
