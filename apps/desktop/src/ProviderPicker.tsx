import React, { useCallback, useEffect, useState } from "react";
import { useI18n } from "./i18n";

export type Connection = { id: string; name: string; available: boolean; verified: boolean; detail: string; detail_code?: string };
type Listing = { active: string; providers: Connection[] };

type Props = {
  request: <T>(method: string, params: object) => Promise<T>;
  /** Called with the provider id that became active. */
  onChanged: (active: string) => void;
  /** Shown instead of a close button when there is no connection yet. */
  required: boolean;
  onClose: () => void;
  companion: string;
};

export function ProviderPicker({ request, onChanged, required, onClose, companion }: Props) {
  const { t } = useI18n();
  const [listing, setListing] = useState<Listing | null>(null);
  const [error, setError] = useState("");
  const [switching, setSwitching] = useState("");

  const refresh = useCallback(async () => {
    setError("");
    try {
      setListing(await request<Listing>("provider.list", {}));
    } catch (failure) {
      setError(String(failure));
    }
  }, [request]);

  useEffect(() => { void refresh(); }, [refresh]);

  async function choose(id: string) {
    setSwitching(id);
    setError("");
    try {
      const result = await request<{ active: string }>("provider.set", { provider: id });
      onChanged(result.active);
    } catch (failure) {
      setError(String(failure));
    } finally {
      setSwitching("");
    }
  }

  return (
    <section className="picker" aria-labelledby="picker-title">
      <h2 id="picker-title">{required ? t("picker.requiredTitle", { companion }) : t("picker.changeTitle")}</h2>
      <p className="picker-lead">
        {required ? t("picker.requiredLead", { companion }) : t("picker.changeLead")}
      </p>
      {error && <p className="notice" role="alert">{error}</p>}
      {!listing && !error && <p className="picker-lead">{t("picker.checking")}</p>}
      <ul className="picker-list">
        {listing?.providers.map((connection) => {
          const active = listing.active === connection.id;
          return (
            <li key={connection.id} className={`picker-item ${connection.available ? "" : "is-off"} ${active ? "is-active" : ""}`}>
              <div>
                <strong>{connection.name}</strong>
                {active && <span className="picker-badge">{t("picker.inUse")}</span>}
                {connection.available && !connection.verified && <span className="picker-badge picker-badge-soft">{t("picker.notVerified")}</span>}
                <small>{connection.detail_code ? t(`detail.${connection.detail_code}`, {}, connection.detail) : connection.detail}</small>
              </div>
              <button type="button" disabled={!connection.available || active || switching !== ""} onClick={() => void choose(connection.id)}>
                {switching === connection.id ? t("picker.connecting") : active ? t("picker.selected") : t("picker.use")}
              </button>
            </li>
          );
        })}
      </ul>
      <div className="picker-actions">
        <button type="button" className="picker-refresh" onClick={() => void refresh()}>{t("picker.checkAgain")}</button>
        {!required && <button type="button" className="picker-refresh" onClick={onClose}>{t("picker.close")}</button>}
      </div>
    </section>
  );
}
