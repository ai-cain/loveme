export type Locales = Record<string, Record<string, string>>;
export function format(template: string, vars?: Record<string, string | number>): string;
export function translate(locales: Locales, language: string, defaultLanguage: string, key: string, vars?: Record<string, string | number>, fallback?: string): string;
export function languageList(locales: Locales): { code: string; name: string }[];
export function validLanguageTag(tag: unknown): boolean;
