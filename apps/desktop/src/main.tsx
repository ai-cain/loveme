import React, { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ProviderPicker } from "./ProviderPicker";
import { CompanionSettings, ModelSetting, Onboarding, type Settings, type SettingsReply } from "./Companion";
import "./style.css";
import { isCurrent, pageBackward, pageForward, requestId, definitiveChatFailure, providerInfo, normalizeProfile } from "./logic.mjs";

type Page = "chat" | "tasks" | "memory" | "settings";
type Message = { role: string; content: string };
type Task = { id: string; title: string; status: string };
type Memory = { id: string; category: string; content: string };
type Language = "auto" | "en" | "es";
type Tone = "warm" | "playful" | "direct";
type Profile = { preferred_name: string | null; language: Language; tone: Tone };
type PageResult<T> = { next_cursor: number | null } & T;

async function request<T>(method: string, params: object, id = crypto.randomUUID()): Promise<T> {
  return invoke<T>("daemon_request", { method, params, id });
}

function App() {
  const [page, setPage] = useState<Page>("chat");
  const [theme, setTheme] = useState<"light" | "dark">(() => matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark");
  const [messages, setMessages] = useState<Message[]>([]);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [memories, setMemories] = useState<Memory[]>([]);
  const [input, setInput] = useState("");
  const [live, setLive] = useState<{ user: string; assistant: string } | null>(null);
  const streamId = useRef("");
  const scroller = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const conversation = useRef(localStorage.getItem("loveme.conversation") || "default");
  const [awareness, setAwareness] = useState(false);
  const [noProvider, setNoProvider] = useState(false);
  const [model, setModel] = useState("");
  const [settingsReply, setSettingsReply] = useState<SettingsReply | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [notice, setNotice] = useState("");
  const [connected, setConnected] = useState(false);
  const [provider, setProvider] = useState<{ id: string; name: string; notice: string } | null>(null);
  const [preferredName, setPreferredName] = useState("");
  const [nameDraft, setNameDraft] = useState("");
  const [language, setLanguage] = useState<Language>("auto");
  const [languageDraft, setLanguageDraft] = useState<Language>("auto");
  const [tone, setTone] = useState<Tone>("warm");
  const [toneDraft, setToneDraft] = useState<Tone>("warm");
  const [savingProfile, setSavingProfile] = useState(false);
  const [busy, setBusy] = useState(false);
  const [after, setAfter] = useState(0);
  const [next, setNext] = useState<number | null>(null);
  const [previous, setPrevious] = useState<number[]>([]);
  const [loading, setLoading] = useState(false);
  const [editing, setEditing] = useState<Memory | null>(null);
  const pending = useRef<Record<Page, Map<string, string>>>({ chat: new Map(), tasks: new Map(), memory: new Map(), settings: new Map() });
  const currentPage = useRef<Page>("chat");
  const generation = useRef(0);
  const submitting = useRef(false);

  const navigate = useCallback((view: Page) => {
    if (view === currentPage.current) return;
    currentPage.current = view;
    generation.current += 1;
    setPage(view);
  }, []);

  const load = useCallback(async (view: Page, cursor: number): Promise<boolean> => {
    const sequence = ++generation.current;
    setLoading(true);
    try {
      if (view === "settings") {
        const profile = await request<Profile>("profile.get", {});
        if (!isCurrent(sequence, generation.current, view, currentPage.current)) return false;
        const name = profile.preferred_name ?? "";
        setPreferredName(name);
        setNameDraft(name);
        setLanguage(profile.language ?? "auto");
        setLanguageDraft(profile.language ?? "auto");
        setTone(profile.tone ?? "warm");
        setToneDraft(profile.tone ?? "warm");
        setConnected(true); setNotice(""); setAfter(cursor);
        return true;
      }
      const method = view === "chat" ? "chat.history" : view === "tasks" ? "tasks.list" : "memory.list";
      const params = view === "chat" ? { conversation_id: conversation.current, after: cursor } : view === "tasks" ? { limit: 50, after: cursor } : { after: cursor };
      const data = await request<PageResult<{ messages?: Message[]; tasks?: Task[]; memories?: Memory[] }>>(method, params);
      if (!isCurrent(sequence, generation.current, view, currentPage.current)) return false;
      if (view === "chat") setMessages(data.messages ?? []);
      else if (view === "tasks") setTasks(data.tasks ?? []);
      else setMemories(data.memories ?? []);
      setNext(data.next_cursor); setConnected(true); setNotice(""); setAfter(cursor);
      return true;
    } catch (error) {
      if (isCurrent(sequence, generation.current, view, currentPage.current)) {
        setConnected(false); setNotice(String(error));
      }
      return false;
    } finally {
      if (sequence === generation.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (page !== "chat") setPickerOpen(false);
  }, [page]);

  useEffect(() => {
    if (page === "chat" && stickToBottom.current) scroller.current?.scrollTo({ top: scroller.current.scrollHeight });
  }, [messages, live, page]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;
    listen<{ id: string; text: string }>("chat-delta", (event) => {
      if (event.payload.id !== streamId.current) return;
      setLive((current) => current && { ...current, assistant: current.assistant + event.payload.text });
    }).then((unlisten) => { if (cancelled) unlisten(); else stop = unlisten; });
    return () => { cancelled = true; stop?.(); };
  }, []);

  useEffect(() => {
    let active = true;
    const remembered = localStorage.getItem("loveme.awareness") === "1";
    void request<{ enabled?: boolean }>("system.awareness.set", { enabled: remembered })
      .then((result) => { if (active) setAwareness(result.enabled === true); })
      .catch(() => { if (active) setAwareness(false); });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    let active = true;
    void request<SettingsReply>("settings.get", {}).then((reply) => {
      if (active) setSettingsReply(reply);
    }).catch(() => undefined);
    return () => { active = false; };
  }, []);

  useEffect(() => {
    let active = true;
    void request<{ provider?: string; model?: string | null }>("status.get", {}).then((status) => {
      if (!active) return;
      setProvider(providerInfo(status.provider));
      setNoProvider(status.provider === "none");
      setModel(status.model ?? "");
    }).catch(() => { if (active) setProvider(null); });
    return () => { active = false; };
  }, []);
  useEffect(() => {
    setAfter(0); setPrevious([]); setNext(null); setInput(""); setEditing(null);
    void load(page, 0);
    return () => { generation.current += 1; };
  }, [page, load]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey)) return;
      const views: Record<string, Page> = { "1": "chat", "2": "tasks", "3": "memory", "4": "settings" };
      if (views[event.key]) { event.preventDefault(); navigate(views[event.key]); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navigate]);

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    const text = input.trim();
    if (!text || busy || loading || submitting.current) return;
    submitting.current = true;
    setBusy(true);
    const view = page;
    if (view === "chat") {
      try {
        const status = await request<{ provider?: string }>("status.get", {});
        const current = providerInfo(status.provider);
        if (!current || current.name !== provider?.name) {
          setProvider(current);
          setNotice(current ? "The chat provider changed. Review the notice before sending." : "Chat provider could not be verified.");
          submitting.current = false;
          setBusy(false);
          return;
        }
      } catch (error) {
        setProvider(null);
        setNotice(`Chat provider could not be verified. ${String(error)}`);
        submitting.current = false;
        setBusy(false);
        return;
      }
    }
    const cursor = after;
    const editingMemory = editing;
    if (view === "memory" && !editingMemory && !window.confirm("Save this memory locally? You can delete it later.")) { submitting.current = false; setBusy(false); return; }
    const method = view === "chat" ? "chat.send" : view === "tasks" ? "tasks.create" : editingMemory ? "memory.update" : "memory.create";
    const id = (!editingMemory ? requestId(pending.current[view], text, () => crypto.randomUUID()) : crypto.randomUUID()) as `${string}-${string}-${string}-${string}-${string}`;
    const params = view === "chat" ? { conversation_id: conversation.current, text, expected_provider: provider?.id } : view === "tasks" ? { title: text } : editingMemory ? { id: editingMemory.id, category: editingMemory.category, content: text } : { category: "preference", content: text, consent: true };
    try {
      let result: { updated?: boolean } = {};
      if (view === "chat") {
        streamId.current = id;
        stickToBottom.current = true;
        setLive({ user: text, assistant: "" });
        setInput("");
        await invoke("daemon_chat_stream", { id, text, conversationId: conversation.current, expectedProvider: provider?.id ?? "" });
        void refreshModel();
      } else {
        result = await request<{ updated?: boolean }>(method, params, id);
      }
      if (editingMemory && result.updated !== true) throw new Error("Memory no longer exists. Refresh the list.");
      if (!editingMemory) pending.current[view].delete(text);
      if (view === currentPage.current) { setInput(""); setEditing(null); await load(view, cursor); }
    } catch (error) {
      if (view === "chat" && String(error).includes("CONFLICT: Active provider changed; check status before sending")) {
        pending.current.chat.delete(text);
        try {
          const status = await request<{ provider?: string }>("status.get", {});
          if (view === currentPage.current) {
            setProvider(providerInfo(status.provider));
            setNotice("The chat provider changed. Review the notice before sending.");
          }
        } catch {
          if (view === currentPage.current) {
            setProvider(null);
            setNotice("Chat provider could not be verified. Your message is still in the input.");
          }
        }
      } else if (view === "chat" && definitiveChatFailure(error) !== null) {
        pending.current.chat.delete(text);
        if (view === currentPage.current) {
          await load(view, cursor);
          setNotice(`${provider?.name ?? "The provider"} could not answer: ${definitiveChatFailure(error)}. Your message is still in the input; you can try again.`);
        }
      } else if (view === currentPage.current) setNotice(`Result unknown. ${editingMemory ? "Refresh to check." : "Retry the same text to use the same request."} ${String(error)}`);
    } finally { setLive(null); streamId.current = ""; submitting.current = false; setBusy(false); }
  }

  async function action(method: string, id: string) {
    if (method === "memory.delete" && !window.confirm("Delete this memory?")) return;
    const view = page;
    const cursor = after;
    setBusy(true);
    try {
      const result = await request<{ deleted?: boolean }>(method, { id });
      if (method === "memory.delete" && result.deleted !== true) throw new Error("Memory no longer exists. Refresh the list.");
      if (view === currentPage.current) { setEditing(null); setInput(""); await load(view, cursor); }
    } catch (error) { if (view === currentPage.current) setNotice(`Action result unknown. Refresh to check: ${String(error)}`); }
    finally { setBusy(false); }
  }

  async function saveProfile(event: React.FormEvent) {
    event.preventDefault();
    if (savingProfile || loading) return;
    const value = normalizeProfile(nameDraft, languageDraft, toneDraft);
    setSavingProfile(true);
    try {
      const profile = await request<Profile>("profile.set", value);
      const saved = profile.preferred_name ?? "";
      setPreferredName(saved);
      setNameDraft(saved);
      setLanguage(profile.language);
      setLanguageDraft(profile.language);
      setTone(profile.tone);
      setToneDraft(profile.tone);
      setNotice("Your profile is saved. ♡");
    } catch (error) {
      setNotice(`Could not save your profile. ${String(error)}`);
    } finally {
      setSavingProfile(false);
    }
  }

  async function clearPreferredName() {
    if (savingProfile || loading) return;
    setSavingProfile(true);
    try {
      const profile = await request<Profile>("profile.set", normalizeProfile(null, languageDraft, toneDraft));
      setPreferredName(""); setNameDraft("");
      setLanguage(profile.language); setLanguageDraft(profile.language);
      setTone(profile.tone); setToneDraft(profile.tone);
      setNotice("Your name preference was cleared.");
    } catch (error) {
      setNotice(`Could not clear your name preference. ${String(error)}`);
    } finally { setSavingProfile(false); }
  }

  async function refreshModel() {
    try {
      const status = await request<{ model?: string | null }>("status.get", {});
      setModel(status.model ?? "");
    } catch { /* the model label is informational */ }
  }

  async function chooseModel(value: string | null) {
    try {
      await request("provider.model.set", { model: value });
      await refreshModel();
      setNotice(value === null ? "Using the provider's default model." : `Now using ${value}. This choice is remembered.`);
    } catch (error) {
      setNotice(`Could not change the model. ${String(error)}`);
    }
  }

  async function providerChanged(id: string) {
    setProvider(providerInfo(id));
    void refreshModel();
    setNoProvider(false);
    setPickerOpen(false);
    setNotice(`Now chatting through ${providerInfo(id)?.name ?? id}.`);
  }

  async function newChat() {
    if (busy || submitting.current) return;
    conversation.current = `chat-${crypto.randomUUID()}`;
    localStorage.setItem("loveme.conversation", conversation.current);
    pending.current.chat.clear();
    setPickerOpen(false);
    stickToBottom.current = true;
    setLive(null); setMessages([]); setInput(""); setPrevious([]); setNext(null); setAfter(0);
    setNotice("New chat started. Your earlier messages are still saved.");
    if (page !== "chat") navigate("chat");
  }

  async function toggleAwareness() {
    const enabled = !awareness;
    try {
      await request("system.awareness.set", { enabled });
      localStorage.setItem("loveme.awareness", enabled ? "1" : "0");
      setAwareness(enabled);
    } catch (error) {
      setNotice(`Could not change desktop awareness. ${String(error)}`);
    }
  }

  async function nextPage() {
    if (next === null || loading) return;
    const old = after;
    if (await load(page, next)) setPrevious((value) => pageForward(value, old));
  }
  async function previousPage() {
    const cursor = previous.at(-1);
    if (cursor !== undefined && !loading && await load(page, cursor)) setPrevious(pageBackward);
  }

  const companionName = settingsReply?.settings.companion_name ?? "Loveme";
  if (settingsReply && !settingsReply.settings.setup_done) {
    return <div className="app" data-theme={theme}><Onboarding request={request} onDone={(settings) => { setSettingsReply({ ...settingsReply, settings }); void load(page, 0); }} /></div>;
  }

  return <div className="app" data-theme={theme}>
    <aside className="sidebar">
      <div className="brand"><div className="brand-mark">♡</div><div><strong>{companionName}</strong><small>your favorite dependency</small></div></div>
      <div className="sidebar-label">YOUR SPACE</div>
      <nav aria-label="Main navigation">
        {([ ["chat", "Chat", "◌"], ["tasks", "Tasks", "✓"], ["memory", "Memory", "✳"], ["settings", "Settings", "⚙"] ] as const).map(([key, label, icon], index) =>
          <button className={page === key ? "nav active" : "nav"} key={key} onClick={() => navigate(key)} aria-current={page === key ? "page" : undefined}><span className="nav-icon">{icon}</span>{label}<kbd>⌃ {index + 1}</kbd></button>)}
      </nav>
      <div className="sidebar-bottom"><button className="theme-button" onClick={() => setTheme(theme === "dark" ? "light" : "dark")}>{theme === "dark" ? "☼  Light appearance" : "☾  Dark appearance"}</button><p><span className={connected ? "dot on" : "dot"} />{connected ? "Daemon connected" : "Daemon unavailable"}</p><p className="provider-status"><span className={provider?.id === "mock" ? "dot mock" : provider ? "dot on" : "dot"} />{provider ? provider.id === "mock" ? "Mock mode" : `${provider.name} connected` : "Provider unavailable"}</p></div>
    </aside>
    <main className="main">
      <header className="top"><div><p className="eyebrow">YOUR LITTLE CORNER</p><h1>{page === "chat" ? "A moment together." : page === "tasks" ? "A little more organised." : page === "memory" ? "Things worth remembering." : "Your companion, your way."}</h1><p className="subtitle">{page === "chat" ? "A little company for whatever you’re working on." : page === "tasks" ? "Keep track of what you want to do." : page === "memory" ? "A space for the things you choose to share." : "A few little details to make this feel like yours."}</p></div><button className="refresh" onClick={() => void load(page, after)} disabled={busy || loading} aria-label="Refresh current view">↻</button></header>
      {notice && <div className="notice" role="status">{notice}</div>}
      <section className={`panel panel-${page}`} aria-label={page}>
        <div className="panel-heading"><div><span className="panel-icon">{page === "chat" ? "♡" : page === "tasks" ? "✓" : page === "memory" ? "✳" : "⚙"}</span><strong>{page === "chat" ? "Conversation" : page === "tasks" ? "Your tasks" : page === "memory" ? "Your memories" : "Profile & preferences"}</strong></div>{page === "chat" && <div className="panel-actions"><button type="button" className="new-chat" disabled={busy || loading} onClick={() => void newChat()}>+ New chat</button><span className={`pill ${provider?.id === "mock" ? "pill-mock" : ""}`}>{provider ? provider.id === "mock" ? "Mock mode · simulated" : `${provider.name} · ${model || "cloud"}` : "Provider unavailable"}</span></div>}</div>
        {page === "chat" && provider?.notice && <p className="consent-note" role="status">{provider.notice}</p>}
        <div className="content" ref={scroller} onScroll={(event) => { const el = event.currentTarget; stickToBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 120; }}>
          {page === "chat" && (noProvider || pickerOpen) && <ProviderPicker request={request} required={noProvider} onChanged={(id) => void providerChanged(id)} onClose={() => setPickerOpen(false)} />}
          {page === "chat" && !noProvider && !pickerOpen && (messages.length || live ? messages.map((m, i) => <article className={`message ${m.role === "user" ? "user" : "assistant"}`} key={i}><div className="avatar">{m.role === "user" ? "Y" : "♡"}</div><div><span className="sender">{m.role === "user" ? "You" : companionName}</span><p>{m.content}</p></div></article>) : <div className="empty"><span>♡</span><h2>Say hello.</h2><p>Your conversation will appear here.</p></div>)}
          {page === "chat" && live && <>
            <article className="message user"><div className="avatar">Y</div><div><span className="sender">You</span><p>{live.user}</p></div></article>
            <article className="message assistant"><div className="avatar">♡</div><div><span className="sender">{companionName}</span>{live.assistant ? <p>{live.assistant}</p> : <p className="thinking" aria-label={`${companionName} is thinking`}><span /><span /><span /></p>}</div></article>
          </>}
          {page === "tasks" && (tasks.length ? tasks.map((task) => <div className="row" key={task.id}><button className="check" aria-label={`Complete ${task.title}`} disabled={busy || task.status === "completed"} onClick={() => void action("tasks.complete", task.id)}>{task.status === "completed" ? "✓" : ""}</button><span className={task.status === "completed" ? "done" : ""}>{task.title}</span><small>{task.status}</small></div>) : <div className="empty"><span>✓</span><h2>A little breathing room.</h2><p>Your tasks will appear here.</p></div>)}
          {page === "memory" && (memories.length ? memories.map((memory) => <div className="row memory-row" key={memory.id}><div><small>{memory.category}</small><p>{memory.content}</p></div><button className="text-button" disabled={busy || loading} onClick={() => { setEditing(memory); setInput(memory.content); }}>Edit</button><button className="text-button" disabled={busy || loading} onClick={() => void action("memory.delete", memory.id)}>Delete</button></div>) : <div className="empty"><span>✳</span><h2>Room to remember.</h2><p>Only save what you choose to share.</p></div>)}
          {page === "settings" && <div className="settings-layout">
            {settingsReply && <CompanionSettings request={request} reply={settingsReply} onSaved={(settings) => setSettingsReply({ ...settingsReply, settings })} />}
            <section className="settings-card profile-card" aria-labelledby="profile-title">
              <div className="settings-card-heading"><span className="settings-icon">✦</span><div><h2 id="profile-title">A name that feels right</h2><p>Choose what Loveme calls you in conversation.</p></div></div>
              <form className="profile-form" onSubmit={saveProfile}>
                <label htmlFor="preferred-name">What should Loveme call you?</label>
                <input id="preferred-name" value={nameDraft} onChange={(event) => setNameDraft(event.target.value)} maxLength={80} placeholder="Your name or nickname" autoComplete="nickname" />
                <p className="field-hint">{preferredName ? `Loveme will call you ${preferredName}.` : "Leave it blank and Loveme will not assume a name."}</p>
                <div className="preference-fields">
                  <div className="preference-field"><label htmlFor="reply-language">Reply language</label><select id="reply-language" value={languageDraft} onChange={(event) => setLanguageDraft(event.target.value as Language)}><option value="auto">Automatic</option><option value="en">English</option><option value="es">Spanish</option></select></div>
                  <div className="preference-field"><label htmlFor="reply-tone">Conversation tone</label><select id="reply-tone" value={toneDraft} onChange={(event) => setToneDraft(event.target.value as Tone)}><option value="warm">Warm</option><option value="playful">Playful</option><option value="direct">Direct</option></select></div>
                </div>
                <div className="profile-actions"><button className="send" disabled={savingProfile || loading || (nameDraft.trim() === preferredName && languageDraft === language && toneDraft === tone)}>{savingProfile ? "Saving…" : "Save preferences"}</button><button className="clear-button" type="button" disabled={savingProfile || loading || (!nameDraft && !preferredName)} onClick={() => void clearPreferredName()}>Clear name</button></div>
              </form>
            </section>
            <section className="settings-card awareness-card" aria-labelledby="awareness-title">
              <div className="settings-card-heading"><span className="settings-icon">◐</span><div><h2 id="awareness-title">See what I'm doing</h2><p>Let Loveme know which app is focused and which apps are running, so it can answer "what am I doing?".</p></div></div>
              <div className="awareness-row"><label className="switch"><input type="checkbox" role="switch" checked={awareness} onChange={() => void toggleAwareness()} /><span>{awareness ? "On" : "Off"}</span></label></div>
              <p className="provider-privacy">When on, each chat message also sends the focused app name and the names and memory use of your largest running apps to {provider?.name ?? "your provider"}. Window titles, files and app contents are never read. You can turn it off at any time.</p>
            </section>
            <section className="settings-card provider-card" aria-labelledby="provider-title">
              <div className="settings-card-heading"><span className="settings-icon">◉</span><div><h2 id="provider-title">Your AI connection</h2><p>Loveme uses the provider selected by the daemon.</p></div></div>
              <div className={`provider-detail provider-detail-${provider?.id ?? "none"}`}><span className={`provider-orb ${provider?.id === "mock" ? "is-mock" : provider ? "is-online" : ""}`} /><div><strong>{provider ? provider.id === "mock" ? "Mock provider" : provider.name : "Not connected"}</strong><small>{provider ? provider.id === "mock" ? "Replies are simulated; connect a model for real chat." : "Cloud model · your messages are sent to this provider." : "Start the Loveme service to connect."}</small></div><span className="provider-badge">{provider?.id === "mock" ? "DEMO" : provider ? "ONLINE" : "OFFLINE"}</span></div>
              {provider?.notice && <p className="provider-privacy">{provider.notice}</p>}
              {provider && model && <p className="provider-privacy">Model: <strong>{model}</strong></p>}
              {settingsReply && provider && ["claude", "ovh"].includes(provider.id) && <ModelSetting providerName={provider.name} current={model} suggestions={settingsReply.options.model_suggestions[provider.id] ?? []} onSave={chooseModel} />}
              <div className="awareness-row"><button type="button" className="new-chat" onClick={() => { setPickerOpen(true); navigate("chat"); }}>Change provider</button></div>
            </section>
          </div>}
        </div>
        {page !== "settings" && <div className="pagination"><button disabled={!previous.length || busy || loading} onClick={() => void previousPage()}>← Previous</button><span>{next !== null ? "More available" : "Latest on this page"}</span><button disabled={next === null || busy || loading} onClick={() => void nextPage()}>Next →</button></div>}
        {page !== "settings" && !(page === "chat" && (noProvider || pickerOpen)) && <form className="composer" onSubmit={submit}><label className="sr-only" htmlFor="message">{page === "chat" ? "Message" : page === "tasks" ? "New task" : editing ? "Edit memory" : "New memory"}</label><input id="message" value={input} onChange={(event) => setInput(event.target.value)} maxLength={page === "tasks" ? 1024 : 32768} placeholder={page === "chat" ? "Write a message…" : page === "tasks" ? "Add a task…" : editing ? "Edit a memory…" : "Add a memory…"} /><button className="send" disabled={busy || loading || !input.trim()}>{page === "chat" ? "Send ↑" : editing ? "Save" : "Add +"}</button></form>}
        {page === "memory" && <p className="consent-note">{editing ? <button type="button" className="text-button" onClick={() => { setEditing(null); setInput(""); }}>Cancel editing</button> : "Saving a memory requires your confirmation."}</p>}
      </section>
      <footer>Made with care, stored on your device <span>♡</span></footer>
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(<React.StrictMode><App /></React.StrictMode>);
