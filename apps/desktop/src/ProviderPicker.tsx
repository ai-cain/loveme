import React, { useCallback, useEffect, useState } from "react";

export type Connection = { id: string; name: string; available: boolean; verified: boolean; detail: string };
type Listing = { active: string; providers: Connection[] };

type Props = {
  request: <T>(method: string, params: object) => Promise<T>;
  /** Called with the provider id that became active. */
  onChanged: (active: string) => void;
  /** Shown instead of a close button when there is no connection yet. */
  required: boolean;
  onClose: () => void;
};

export function ProviderPicker({ request, onChanged, required, onClose }: Props) {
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
      <h2 id="picker-title">{required ? "Connect Loveme to an AI" : "Change provider"}</h2>
      <p className="picker-lead">
        {required
          ? "Loveme needs a working connection before you can chat. Pick one that is ready."
          : "Choose which connection answers your messages. Your conversations stay the same."}
      </p>
      {error && <p className="notice" role="alert">{error}</p>}
      {!listing && !error && <p className="picker-lead">Checking your connections…</p>}
      <ul className="picker-list">
        {listing?.providers.map((connection) => {
          const active = listing.active === connection.id;
          return (
            <li key={connection.id} className={`picker-item ${connection.available ? "" : "is-off"} ${active ? "is-active" : ""}`}>
              <div>
                <strong>{connection.name}</strong>
                {active && <span className="picker-badge">In use</span>}
                {connection.available && !connection.verified && <span className="picker-badge picker-badge-soft">Not verified</span>}
                <small>{connection.detail}</small>
              </div>
              <button type="button" disabled={!connection.available || active || switching !== ""} onClick={() => void choose(connection.id)}>
                {switching === connection.id ? "Connecting…" : active ? "Selected" : "Use"}
              </button>
            </li>
          );
        })}
      </ul>
      <div className="picker-actions">
        <button type="button" className="picker-refresh" onClick={() => void refresh()}>Check again</button>
        {!required && <button type="button" className="picker-refresh" onClick={onClose}>Close</button>}
      </div>
    </section>
  );
}
