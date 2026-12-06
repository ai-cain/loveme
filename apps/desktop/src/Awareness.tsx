import React, { useState } from "react";
import { useI18n } from "./i18n";
import type { Settings } from "./Companion";

type Request = <T>(method: string, params: object) => Promise<T>;
type Source = "windows" | "music" | "apps" | "detect_projects";
const SOURCES: Source[] = ["windows", "detect_projects", "music", "apps"];

/** Per-source consent for what the companion may know about the user's computer. */
export function AwarenessCard({ request, settings, companion, providerName, onSaved }: {
  request: Request;
  settings: Settings;
  companion: string;
  providerName: string;
  onSaved: (settings: Settings) => void;
}) {
  const { t } = useI18n();
  const awareness = settings.awareness;
  const [project, setProject] = useState("");
  const [ignore, setIgnore] = useState(awareness.ignore.join(", "));
  const [preview, setPreview] = useState<string | null>(null);
  const [error, setError] = useState("");

  async function save(patch: object) {
    setError("");
    try {
      const saved = await request<{ settings: Settings }>("settings.set", { awareness: patch });
      onSaved(saved.settings);
      if (preview !== null) await showPreview();
    } catch (failure) {
      setError(t("see.failed", { error: String(failure) }));
    }
  }

  async function showPreview() {
    try {
      const result = await request<{ text: string }>("awareness.preview", {});
      setPreview(result.text);
    } catch (failure) {
      setError(t("see.failed", { error: String(failure) }));
    }
  }

  const ignoreWords = ignore.split(",").map((word) => word.trim()).filter(Boolean);
  const ignoreChanged = ignoreWords.join("\n") !== awareness.ignore.join("\n");

  return (
    <section className="settings-card awareness-card" aria-labelledby="see-title">
      <div className="settings-card-heading"><span className="settings-icon">◐</span><div><h2 id="see-title">{t("see.title")}</h2><p>{t("see.lead", { companion })}</p></div></div>
      {error && <p className="notice" role="alert">{error}</p>}
      <div className="source-list">
        {SOURCES.map((source) => (
          <label key={source} className="switch source-row">
            <input type="checkbox" role="switch" checked={awareness[source]} onChange={() => void save({ [source]: !awareness[source] })} />
            <span>{t(`see.${source}`)}</span>
          </label>
        ))}
      </div>
      <div className="preference-field">
        <label htmlFor="see-project">{t("see.projects")}</label>
        <ul className="path-list">
          {awareness.projects.map((path) => (
            <li key={path}><code>{path}</code><button type="button" className="text-button" onClick={() => void save({ projects: awareness.projects.filter((entry) => entry !== path) })}>{t("see.remove")}</button></li>
          ))}
        </ul>
        <div className="model-row">
          <input id="see-project" value={project} placeholder={t("see.projectPlaceholder")} onChange={(event) => setProject(event.target.value)} />
          <button type="button" className="new-chat" disabled={!project.trim().startsWith("/")} onClick={() => { void save({ projects: [...awareness.projects, project.trim()] }); setProject(""); }}>{t("see.add")}</button>
        </div>
      </div>
      <div className="preference-field">
        <label htmlFor="see-ignore">{t("see.ignore")}</label>
        <div className="model-row">
          <input id="see-ignore" value={ignore} placeholder={t("see.ignorePlaceholder")} onChange={(event) => setIgnore(event.target.value)} />
          <button type="button" className="new-chat" disabled={!ignoreChanged} onClick={() => void save({ ignore: ignoreWords })}>{t("see.saveIgnore")}</button>
        </div>
        <p className="field-hint">{t("see.ignoreHint")}</p>
      </div>
      <p className="provider-privacy">{t("see.privacy", { provider: providerName })}</p>
      <div className="awareness-row">
        <button type="button" className="new-chat" onClick={() => (preview === null ? void showPreview() : setPreview(null))}>{preview === null ? t("see.preview") : t("see.hidePreview")}</button>
      </div>
      {preview !== null && (<><p className="field-hint">{t("see.previewTitle")}</p><pre className="preview-text">{preview}</pre></>)}
    </section>
  );
}
