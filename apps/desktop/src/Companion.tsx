import React, { useEffect, useState } from "react";

export type Settings = {
  companion_name: string;
  companion_gender: string;
  user_gender: string;
  mode: string;
  setup_done: boolean;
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

const GENDER_LABELS: Record<string, string> = { feminine: "Feminine", masculine: "Masculine", neutral: "Neutral" };

type Draft = { name: string; companionGender: string; userGender: string; mode: string };

function CompanionFields({ draft, options, onChange }: { draft: Draft; options: SettingsOptions; onChange: (draft: Draft) => void }) {
  return (
    <>
      <div className="preference-field">
        <label htmlFor="companion-name">Companion's name</label>
        <input id="companion-name" value={draft.name} maxLength={40} onChange={(event) => onChange({ ...draft, name: event.target.value })} />
      </div>
      <fieldset className="choice-group">
        <legend>Companion's gender (how it speaks about itself)</legend>
        {options.genders.map((gender) => (
          <label key={gender} className={`choice ${draft.companionGender === gender ? "is-selected" : ""}`}>
            <input type="radio" name="companion-gender" value={gender} checked={draft.companionGender === gender} onChange={() => onChange({ ...draft, companionGender: gender })} />
            {GENDER_LABELS[gender] ?? gender}
          </label>
        ))}
      </fieldset>
      <fieldset className="choice-group">
        <legend>Your gender (how your companion addresses you)</legend>
        {options.genders.map((gender) => (
          <label key={gender} className={`choice ${draft.userGender === gender ? "is-selected" : ""}`}>
            <input type="radio" name="user-gender" value={gender} checked={draft.userGender === gender} onChange={() => onChange({ ...draft, userGender: gender })} />
            {GENDER_LABELS[gender] ?? gender}
          </label>
        ))}
      </fieldset>
      <fieldset className="choice-group choice-modes">
        <legend>Mode</legend>
        {options.modes.map((mode) => (
          <label key={mode.id} className={`choice choice-card ${draft.mode === mode.id ? "is-selected" : ""}`}>
            <input type="radio" name="mode" value={mode.id} checked={draft.mode === mode.id} onChange={() => onChange({ ...draft, mode: mode.id })} />
            <strong>{mode.label}</strong>
            <small>{mode.description}</small>
          </label>
        ))}
      </fieldset>
    </>
  );
}

/** First-run screen: nothing else is reachable until both names are set. */
export function Onboarding({ request, onDone }: { request: Request; onDone: (settings: Settings) => void }) {
  const [reply, setReply] = useState<SettingsReply | null>(null);
  const [draft, setDraft] = useState<Draft>({ name: "Loveme", companionGender: "neutral", userGender: "neutral", mode: "companion" });
  const [yourName, setYourName] = useState("");
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    void request<SettingsReply>("settings.get", {}).then((value) => {
      setReply(value);
      setDraft({ name: value.settings.companion_name, companionGender: value.settings.companion_gender, userGender: value.settings.user_gender, mode: value.settings.mode });
    }).catch((failure) => setError(String(failure)));
  }, [request]);

  async function start(event: React.FormEvent) {
    event.preventDefault();
    if (!yourName.trim() || !draft.name.trim() || saving) return;
    setSaving(true);
    setError("");
    try {
      const profile = await request<{ language: string; tone: string }>("profile.get", {});
      await request("profile.set", { preferred_name: yourName.trim(), language: profile.language, tone: profile.tone });
      const saved = await request<{ settings: Settings }>("settings.set", {
        companion_name: draft.name.trim(), companion_gender: draft.companionGender, user_gender: draft.userGender, mode: draft.mode, setup_done: true,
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
        <h1>Let's get to know each other</h1>
        <p className="picker-lead">Tell me who you are and how you want me to be. You can change all of this later in Settings.</p>
        {error && <p className="notice" role="alert">{error}</p>}
        {!reply && !error && <p className="picker-lead">Loading…</p>}
        {reply && (
          <>
            <div className="preference-field">
              <label htmlFor="your-name">Your name</label>
              <input id="your-name" value={yourName} maxLength={80} autoFocus placeholder="What should I call you?" onChange={(event) => setYourName(event.target.value)} />
            </div>
            <CompanionFields draft={draft} options={reply.options} onChange={setDraft} />
            <button className="send" disabled={!yourName.trim() || !draft.name.trim() || saving}>{saving ? "Saving…" : "Start"}</button>
          </>
        )}
      </form>
    </main>
  );
}

/** Settings card for the companion's name, gender and mode. */
export function CompanionSettings({ request, reply, onSaved }: { request: Request; reply: SettingsReply; onSaved: (settings: Settings) => void }) {
  const [draft, setDraft] = useState<Draft>({ name: reply.settings.companion_name, companionGender: reply.settings.companion_gender, userGender: reply.settings.user_gender, mode: reply.settings.mode });
  const [message, setMessage] = useState("");
  const changed = draft.name.trim() !== reply.settings.companion_name || draft.companionGender !== reply.settings.companion_gender || draft.userGender !== reply.settings.user_gender || draft.mode !== reply.settings.mode;

  async function save() {
    try {
      const saved = await request<{ settings: Settings }>("settings.set", { companion_name: draft.name.trim(), companion_gender: draft.companionGender, user_gender: draft.userGender, mode: draft.mode });
      onSaved(saved.settings);
      setMessage("Saved.");
    } catch (failure) {
      setMessage(String(failure));
    }
  }

  return (
    <section className="settings-card" aria-labelledby="companion-title">
      <div className="settings-card-heading"><span className="settings-icon">♡</span><div><h2 id="companion-title">Your companion</h2><p>Name, gender and how your companion relates to you.</p></div></div>
      <CompanionFields draft={draft} options={reply.options} onChange={setDraft} />
      <div className="awareness-row">
        <button type="button" className="new-chat" disabled={!changed || !draft.name.trim()} onClick={() => void save()}>Save</button>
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
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  async function save(model: string | null) {
    setBusy(true);
    try { await onSave(model); setValue(""); } finally { setBusy(false); }
  }
  return (
    <div className="preference-field model-setting">
      <label htmlFor="model-id">Model for {providerName}</label>
      <p className="provider-privacy">Using: <strong>{current || "its default"}</strong>. Type any model id; it is used exactly as written.</p>
      <div className="model-row">
        <input id="model-id" list="model-suggestions" value={value} maxLength={100} placeholder="e.g. a model id or alias" onChange={(event) => setValue(event.target.value)} />
        <datalist id="model-suggestions">{suggestions.map((suggestion) => <option key={suggestion} value={suggestion} />)}</datalist>
        <button type="button" className="new-chat" disabled={busy || !value.trim()} onClick={() => void save(value.trim())}>Use</button>
        <button type="button" className="new-chat" disabled={busy} onClick={() => void save(null)}>Default</button>
      </div>
    </div>
  );
}
