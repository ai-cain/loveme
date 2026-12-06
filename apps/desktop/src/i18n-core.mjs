/** Fill `{name}` placeholders; unknown placeholders are left visible. */
export function format(template, vars = {}) {
  return template.replace(/\{(\w+)\}/g, (match, key) => (key in vars ? String(vars[key]) : match));
}

/** Look a key up in the chosen language, then in the default one, then fall back. */
export function translate(locales, language, defaultLanguage, key, vars = {}, fallback) {
  const text = locales[language]?.[key] ?? locales[defaultLanguage]?.[key];
  return format(text ?? fallback ?? key, vars);
}

/** Languages are whatever locale files exist; each names itself in `_name`. */
export function languageList(locales) {
  return Object.entries(locales)
    .map(([code, dictionary]) => ({ code, name: dictionary._name ?? code }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** Language codes are BCP 47-like tags, so new languages never need a code change. */
export function validLanguageTag(tag) {
  return typeof tag === 'string' && /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8}){0,3}$/.test(tag);
}
