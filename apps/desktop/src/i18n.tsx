import React, { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import { languageList, translate, validLanguageTag, type Locales } from "./i18n-core.mjs";

// Every `locales/<code>.json` is a language; adding a file adds a language.
const modules = import.meta.glob("./locales/*.json", { eager: true, import: "default" }) as Record<string, Record<string, string>>;
export const locales: Locales = Object.fromEntries(
  Object.entries(modules).map(([path, dictionary]) => [path.replace(/^.*\/(.+)\.json$/, "$1"), dictionary]),
);

export const DEFAULT_LANGUAGE = "en";
const STORAGE_KEY = "loveme.language";

type Vars = Record<string, string | number>;
type I18n = {
  language: string;
  languages: { code: string; name: string }[];
  /** True once the user has picked a language on the welcome screen. */
  chosen: boolean;
  setLanguage: (code: string) => void;
  t: (key: string, vars?: Vars, fallback?: string) => string;
};

const Context = createContext<I18n | null>(null);

function stored(): string | null {
  const value = localStorage.getItem(STORAGE_KEY);
  return value && validLanguageTag(value) && value in locales ? value : null;
}

export function I18nProvider({ children }: { children: React.ReactNode }) {
  const [language, setCode] = useState(() => stored() ?? DEFAULT_LANGUAGE);
  const [chosen, setChosen] = useState(() => stored() !== null);
  const languages = useMemo(() => languageList(locales), []);

  useEffect(() => { document.documentElement.lang = language; }, [language]);

  const setLanguage = useCallback((code: string) => {
    if (!(code in locales)) return;
    localStorage.setItem(STORAGE_KEY, code);
    setCode(code);
    setChosen(true);
  }, []);

  const t = useCallback((key: string, vars?: Vars, fallback?: string) => translate(locales, language, DEFAULT_LANGUAGE, key, vars, fallback), [language]);
  const value = useMemo(() => ({ language, languages, chosen, setLanguage, t }), [language, languages, chosen, setLanguage, t]);
  return <Context.Provider value={value}>{children}</Context.Provider>;
}

export function useI18n(): I18n {
  const value = useContext(Context);
  if (!value) throw new Error("useI18n must be used inside I18nProvider");
  return value;
}
