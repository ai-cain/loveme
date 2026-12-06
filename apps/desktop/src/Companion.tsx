import React, { useEffect, useState } from "react";
import { useI18n } from "./i18n";

export type Settings = {
  companion_name: string;
  companion_gender: string;
  user_gender: string;
  mode: string;
  setup_done: boolean;
  awareness: { apps: boolean; windows: boolean; music: boolean; detect_projects: boolean; dev_tools: string[]; projects: string[]; ignore: string[] };
  models: Record<string, string>;
};
export type ModeOption = { id: string; label: string; description: string; check_in_minutes: number | null };
export type SettingsOptions = {
  genders: string[];
  modes: ModeOption[];
  model_suggestions: Record<string, string[]>;
};
export type SettingsReply = { settings: Settings; options: SettingsOptions };
type Request = <T>(method: string, params: object) => Promise<T>;

type Draft = { name: string; companionGender: string; userGender: string; mode: string };

function CompanionFields({ draft, options, onChange }: { draft: Draft; options: SettingsOptions; onChange: (draft: Draft) => void }) {
  const { t } = useI18n();
  const genders = (legend: string, field: "companionGender" | "userGender", name: string) => (
    <fieldset className="choice-group">
      <legend>{legend}</legend>
      {options.genders.map((gender) => (
        <label key={gender} className={`choice ${draft[field] === gender ? "is-selected" : ""}`}>
          <input type="radio" name={name} value={gender} checked={draft[field] === gender} onChange={() => onChange({ ...draft, [field]: gender })} />
          {t(`gender.${gender}`, {}, gender)}
        </label>
      ))}
    </fieldset>
  );
  return (
    <>
      <div className="preference-field">
        <label htmlFor="companion-name">{t("companion.name")}</label>
        <input id="companion-name" value={draft.name} maxLength={40} onChange={(event) => onChange({ ...draft, name: event.target.value })} />
      </div>
      {genders(t("companion.ownGender"), "companionGender", "companion-gender")}
      {genders(t("companion.userGender"), "userGender", "user-gender")}
      <fieldset className="choice-group choice-modes">
        <legend>{t("companion.mode")}</legend>
        {options.modes.map((mode) => (
          <label key={mode.id} className={`choice choice-card ${draft.mode === mode.id ? "is-selected" : ""}`}>
            <input type="radio" name="mode" value={mode.id} checked={draft.mode === mode.id} onChange={() => onChange({ ...draft, mode: mode.id })} />
            <strong>{t(`mode.${mode.id}.label`, {}, mode.label)}</strong>
            <small>{t(`mode.${mode.id}.description`, {}, mode.description)}</small>
          </label>
        ))}
      </fieldset>
    </>
  );
}

function LanguagePicker({ id }: { id: string }) {
  const { language, languages, setLanguage, t } = useI18n();
  return (
    <div className="preference-field">
      <label htmlFor={id}>{t("welcome.language")}</label>
      <select id={id} value={language} onChange={(event) => setLanguage(event.target.value)}>
        {languages.map((entry) => <option key={entry.code} value={entry.code}>{entry.name}</option>)}
      </select>
    </div>
  );
}

/** First-run screens: pick a language, then set both names. Nothing else is reachable before. */
export function Onboarding({ request, onDone }: { request: Request; onDone: (settings: Settings) => void }) {
  const { t, chosen, language, setLanguage } = useI18n();
  const [welcomed, setWelcomed] = useState(chosen);
  const [reply, setReply] = useState<SettingsReply | null>(null);
  const [draft, setDraft] = useState<Draft>({ name: "Loveme", companionGender: "neutral", userGender: "neutral", mode: "companion" });
  const [yourName, setYourName] = useState("");
  const [windows, setWindows] = useState(true);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    void request<SettingsReply>("settings.get", {}).then((value) => {
      setReply(value);
      setDraft({ name: value.settings.companion_name, companionGender: value.settings.companion_gender, userGender: value.settings.user_gender, mode: value.settings.mode });
    }).catch((failure) => setError(String(failure)));
  }, [request]);

  if (!welcomed) {
    return (
      <main className="onboarding">
        <form className="onboarding-card" onSubmit={(event) => { event.preventDefault(); setLanguage(language); setWelcomed(true); }}>
          <h1>{t("welcome.title")}</h1>
          <p className="picker-lead">{t("welcome.lead")}</p>
          <LanguagePicker id="welcome-language" />
          <button className="send">{t("welcome.continue")}</button>
        </form>
      </main>
    );
  }

  async function start(event: React.FormEvent) {
    event.preventDefault();
    if (!yourName.trim() || !draft.name.trim() || saving) return;
    setSaving(true);
    setError("");
    try {
      const profile = await request<{ tone: string }>("profile.get", {});
      await request("profile.set", { preferred_name: yourName.trim(), language, tone: profile.tone });
      const saved = await request<{ settings: Settings }>("settings.set", {
        companion_name: draft.name.trim(), companion_gender: draft.companionGender, user_gender: draft.userGender, mode: draft.mode, setup_done: true,
        awareness: { windows },
      });
      onDone(saved.settings);
    } catch (failure) {
      setError(String(failure));
    } finally {
      setSaving(false);
    }
  }

  return (
    <main className="onboarding">
      <form className="onboarding-card" onSubmit={(event) => void start(event)}>
        <h1>{t("onboarding.title")}</h1>
        <p className="picker-lead">{t("onboarding.lead")}</p>
        {error && <p className="notice" role="alert">{error}</p>}
        {!reply && !error && <p className="picker-lead">{t("onboarding.loading")}</p>}
        {reply && (
          <>
            <div className="preference-field">
              <label htmlFor="your-name">{t("onboarding.yourName")}</label>
              <input id="your-name" value={yourName} maxLength={80} autoFocus placeholder={t("onboarding.yourNamePlaceholder")} onChange={(event) => setYourName(event.target.value)} />
            </div>
            <CompanionFields draft={draft} options={reply.options} onChange={setDraft} />
            <div className="preference-field">
              <label className="switch source-row">
                <input type="checkbox" role="switch" checked={windows} onChange={() => setWindows(!windows)} />
                <span>{t("onboarding.windows", { companion: draft.name.trim() || "Loveme" })}</span>
              </label>
              <p className="field-hint">{t("onboarding.windowsHint")}</p>
            </div>
            <button className="send" disabled={!yourName.trim() || !draft.name.trim() || saving}>{saving ? t("onboarding.saving") : t("onboarding.start")}</button>
            <button type="button" className="clear-button" onClick={() => setWelcomed(false)}>{t("onboarding.back")}</button>
          </>
        )}
      </form>
    </main>
  );
}

/** Settings card for the companion's name, gender and mode. */
export function CompanionSettings({ request, reply, onSaved }: { request: Request; reply: SettingsReply; onSaved: (settings: Settings) => void }) {
  const { t } = useI18n();
  const [draft, setDraft] = useState<Draft>({ name: reply.settings.companion_name, companionGender: reply.settings.companion_gender, userGender: reply.settings.user_gender, mode: reply.settings.mode });
  const [message, setMessage] = useState("");
  const changed = draft.name.trim() !== reply.settings.companion_name || draft.companionGender !== reply.settings.companion_gender || draft.userGender !== reply.settings.user_gender || draft.mode !== reply.settings.mode;

  async function save() {
    try {
      const saved = await request<{ settings: Settings }>("settings.set", { companion_name: draft.name.trim(), companion_gender: draft.companionGender, user_gender: draft.userGender, mode: draft.mode });
      onSaved(saved.settings);
      setMessage(t("companion.saved"));
    } catch (failure) {
      setMessage(String(failure));
    }
  }

  return (
    <section className="settings-card" aria-labelledby="companion-title">
      <div className="settings-card-heading"><span className="settings-icon">♡</span><div><h2 id="companion-title">{t("companion.title")}</h2><p>{t("companion.lead")}</p></div></div>
      <CompanionFields draft={draft} options={reply.options} onChange={setDraft} />
      <div className="awareness-row">
        <button type="button" className="new-chat" disabled={!changed || !draft.name.trim()} onClick={() => void save()}>{t("companion.save")}</button>
        {message && <span className="picker-lead" role="status">{message}</span>}
      </div>
    </section>
  );
}

/** Free-form model for the active provider; suggestions never limit the choice. */
export function ModelSetting({ providerName, current, suggestions, onSave }: {
  providerName: string;
  current: string;
  suggestions: string[];
  onSave: (model: string | null) => Promise<void>;
}) {
  const { t } = useI18n();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  async function save(model: string | null) {
    setBusy(true);
    try { await onSave(model); setValue(""); } finally { setBusy(false); }
  }
  return (
    <div className="preference-field model-setting">
      <label htmlFor="model-id">{t("model.label", { provider: providerName })}</label>
      <p className="provider-privacy">{t("model.using", { model: current || t("model.itsDefault") })}</p>
      <div className="model-row">
        <input id="model-id" list="model-suggestions" value={value} maxLength={100} placeholder={t("model.placeholder")} onChange={(event) => setValue(event.target.value)} />
        <datalist id="model-suggestions">{suggestions.map((suggestion) => <option key={suggestion} value={suggestion} />)}</datalist>
        <button type="button" className="new-chat" disabled={busy || !value.trim()} onClick={() => void save(value.trim())}>{t("model.use")}</button>
        <button type="button" className="new-chat" disabled={busy} onClick={() => void save(null)}>{t("model.default")}</button>
      </div>
    </div>
  );
}
