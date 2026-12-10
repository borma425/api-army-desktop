import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { open as pickPath } from "@tauri-apps/plugin-dialog";
import {
  Activity, ArrowDown, ArrowLeft, ArrowRight, ArrowUpRight, Box, Braces, Check,
  ChevronDown, CircleAlert, CircleHelp, CodeXml, Eye, EyeOff, FolderOpen, KeyRound,
  Layers3, Link2, LoaderCircle, LockKeyhole, Monitor, Plug, Radio, RefreshCw, Search,
  ShieldCheck, Terminal, X,
} from "lucide-react";
import "@fontsource-variable/cairo";
import "@fontsource-variable/manrope";
import { copy, failureCopy, type Copy, type Language } from "./copy";
import mark from "./mark.svg";
import "./style.css";

type Model = { id: string; owned_by: string; output_modalities: string[]; groups: string[] };
type KeyStatus = {
  application: string;
  group: string | null;
  is_enabled: boolean;
  limits: { requests_per_minute: number | null; concurrent_requests: number | null; monthly_tokens: number | null };
  usage: {
    requests_last_minute: number;
    running_requests: number;
    monthly_tokens_used: number;
    monthly_tokens_reserved: number;
    monthly_tokens_remaining: number | null;
    resets_at: string | null;
  };
};
type View = { key: KeyStatus; models: Model[]; verified: Record<string, string[]>; remembered: boolean; storageWarning: boolean };
type Ide = { executable: string | null; extensionVersion: string | null; extensionSupported: boolean };
type Failure = { code: string; status: number; retryAfter?: number; requestId?: string };
type Diagnostic = { at: string; model: string; code: string; requestId: string | null };
type Page = "models" | "integration" | "diagnostics";
type Action = "restore" | "connect" | "refresh" | "test" | "open" | "stop" | "disconnect" | "ide" | "log";
type Phase = "ready" | "experimental" | "unchecked" | "imageOnly";

function failure(value: unknown): Failure {
  if (typeof value === "object" && value && "code" in value && typeof value.code === "string") {
    return value as Failure;
  }
  return { code: "unknown", status: 500 };
}

function message(language: Language, code: string, fallback: string) {
  return failureCopy[code]?.[language === "ar" ? 0 : 1] ?? fallback;
}

function isText(model: Model) {
  return model.output_modalities.includes("text");
}

function phase(view: View, model: Model, group: string): Phase {
  if (!isText(model)) return "imageOnly";
  if (!group || !view.verified[group]?.includes(model.id)) return "unchecked";
  return model.owned_by === "anthropic" || model.id.startsWith("claude-") ? "ready" : "experimental";
}

function Badge({ state, t }: { state: Phase; t: Copy }) {
  const Mark = state === "ready" ? Check : state === "experimental" ? CircleAlert : state === "imageOnly" ? Layers3 : CircleHelp;
  return <span className={"badge " + state}><Mark size={13} aria-hidden="true" />{t[state]}</span>;
}

function App() {
  const [language, setLanguage] = useState<Language>(() => localStorage.getItem("army-language") === "en" ? "en" : "ar");
  const [page, setPage] = useState<Page>("models");
  const [view, setView] = useState<View | null>(null);
  const [ide, setIde] = useState<Ide | null>(null);
  const [busy, setBusy] = useState<Action | null>("restore");
  const [error, setError] = useState<Failure | null>(null);
  const [notice, setNotice] = useState<keyof Copy | null>(null);
  const [key, setKey] = useState("");
  const [reveal, setReveal] = useState(false);
  const [remember, setRemember] = useState(false);
  const [group, setGroup] = useState("");
  const [selected, setSelected] = useState("");
  const [query, setQuery] = useState("");
  const [executable, setExecutable] = useState<string | null>(null);
  const [workspace, setWorkspace] = useState<string | null>(null);
  const [active, setActive] = useState(false);
  const [usageRequested, setUsageRequested] = useState(false);
  const [entries, setEntries] = useState<Diagnostic[]>([]);
  const t = copy[language];
  const DirectionalArrow = language === "ar" ? ArrowLeft : ArrowRight;

  useEffect(() => {
    document.documentElement.lang = language;
    document.documentElement.dir = language === "ar" ? "rtl" : "ltr";
    localStorage.setItem("army-language", language);
  }, [language]);

  useEffect(() => {
    void invoke<Ide>("inspect_ide").then(setIde, () => undefined);
    void invoke<View | null>("initialize").then((next) => {
      if (next) acceptConnection(next);
    }, (reason: unknown) => setError(failure(reason))).finally(() => setBusy(null));
  }, []);

  useEffect(() => {
    if (!usageRequested || page !== "integration") return;
    const usage = document.getElementById("key-usage");
    if (usage instanceof HTMLDetailsElement) {
      usage.open = true;
      usage.querySelector("summary")?.focus();
    }
    setUsageRequested(false);
  }, [page, usageRequested]);

  const groups = useMemo(() => [...new Set(view?.models.flatMap((model) => model.groups))].sort(), [view]);
  const visible = useMemo(() => {
    const term = query.trim().toLowerCase();
    return view?.models.filter((model) => (!group || model.groups.includes(group)) &&
      (!term || model.id.toLowerCase().includes(term) || model.owned_by.toLowerCase().includes(term))) ?? [];
  }, [view, group, query]);
  const model = visible.find((item) => item.id === selected);
  const modelGroup = model && (group || (model.groups.length === 1 ? model.groups[0] : ""));
  const state = view && model ? phase(view, model, modelGroup || "") : "unchecked";
  const verified = state === "ready" || state === "experimental";
  const canLaunch = Boolean(ide?.extensionSupported && (ide?.executable || executable));

  function acceptConnection(next: View) {
    const available = [...new Set(next.models.flatMap((item) => item.groups))];
    setGroup(next.key.group ?? (available.length === 1 ? available[0] : ""));
    setSelected("");
    setView(next);
    setQuery("");
  }

  async function run<T>(action: Action, work: () => Promise<T>, apply: (result: T) => void) {
    setBusy(action);
    setError(null);
    setNotice(null);
    try {
      apply(await work());
    } catch (reason) {
      setError(failure(reason));
    } finally {
      setBusy(null);
    }
  }

  function go(next: Page) {
    setPage(next);
    setError(null);
    setNotice(null);
    if (next === "diagnostics" && !busy) {
      void run("log", () => invoke<Diagnostic[]>("diagnostics"), setEntries);
    }
  }

  function goUsage() {
    go("integration");
    setUsageRequested(true);
  }

  function connect(event: FormEvent) {
    event.preventDefault();
    void run("connect", () => invoke<View>("connect", { key: key.trim(), remember }), (next) => {
      acceptConnection(next);
      setKey("");
      setReveal(false);
      setPage("models");
      setActive(false);
    });
  }

  function disconnect() {
    void run("disconnect", async () => {
      try {
        await invoke("disconnect");
      } finally {
        setView(null);
        setActive(false);
        setPage("models");
      }
    }, () => setNotice("disconnected"));
  }

  function test() {
    if (!model || !modelGroup) return;
    void run("test", () => invoke<View>("test_model", { group: modelGroup, model: model.id }), (next) => {
      setView(next);
      setNotice("success");
    });
  }

  function launch() {
    if (!model || !modelGroup) return;
    if (!canLaunch) {
      go("integration");
      return;
    }
    void run("open", () => invoke("open_ide", { group: modelGroup, model: model.id, executable, workspace }), () => {
      setActive(true);
      setNotice("opened");
    });
  }

  function selectPath(directory: boolean) {
    const apply = directory ? setWorkspace : setExecutable;
    void run("ide", () => pickPath({ multiple: false, directory }), (path) => {
      if (typeof path === "string") apply(path);
    });
  }

  function statusBanner() {
    if (error) {
      return <div className="feedback error" role="alert">
        <CircleAlert size={18} aria-hidden="true" />
        <div>{message(language, error.code, t.simpleError)}
          {error.retryAfter !== undefined && error.retryAfter !== null && <small>{t.retryAfter} {error.retryAfter} {t.seconds}.</small>}
          {error.requestId && <small>{t.requestId} <code dir="ltr">{error.requestId}</code></small>}
        </div>
      </div>;
    }
    if (notice) return <div className="feedback success" role="status"><Check size={18} aria-hidden="true" />{t[notice]}</div>;
    return null;
  }

  return <div className="shell">
    <a className="skip" href="#content">{t.skip}</a>
    <aside className="sidebar">
      <a className="brand" href="#content" onClick={() => go("models")} aria-label="API Army">
        <img src={mark} alt="" width="42" height="42" />
        <span dir="ltr">API <strong>Army</strong></span>
      </a>
      <nav className="navigation" aria-label={language === "ar" ? "التنقّل" : "Navigation"}>
        {([
          ["models", Layers3],
          ["integration", Link2],
          ["diagnostics", Activity],
        ] as const).map(([id, Icon]) =>
          <button key={id} className={page === id ? "current" : ""} aria-current={page === id ? "page" : undefined} onClick={() => go(id)}>
            <Icon size={18} aria-hidden="true" /><span>{t[id]}</span>
          </button>
        )}
      </nav>
      <div className="sidebar-bottom">
        {view && <button className="account" type="button" aria-label={t.usage}
          onClick={goUsage}>
          <div className="account-icon"><ShieldCheck size={17} aria-hidden="true" /></div>
          <div><small>{t.usage}</small><strong><bdi>{view.key.application}</bdi></strong></div>
        </button>}
        <button className="language" type="button" onClick={() => setLanguage(language === "ar" ? "en" : "ar")}>
          <span aria-hidden="true">Aa</span>{t.language}
        </button>
      </div>
    </aside>
    <div className="main">
      <div className="topline">
        <span className="section-name"><span className="section-point" />{t[page]}</span>
        <div className="topline-actions">
          {view && <button className="quick-usage" type="button" onClick={goUsage}>
            <Activity size={14} aria-hidden="true" />{t.usage}
          </button>}
          <span className={"connection " + (view ? "up" : "")}>
            <span />{view ? t.live : busy === "restore" ? t.restoring : t.offline}
          </span>
        </div>
      </div>
      <main className="content" id="content" tabIndex={-1}>
        {statusBanner()}
        {page === "models" && !view && <div className="onboarding">
          <section className="connect">
            <div className="lead-icon"><KeyRound size={25} aria-hidden="true" /></div>
            <h1>{t.authTitle}</h1>
            <p className="intro">{t.authBody}<bdi dir="ltr" className="brand-reference">Claude Code.</bdi></p>
            <form onSubmit={connect}>
              <label htmlFor="army-key">{t.key}</label>
              <div className="key-input">
                <input id="army-key" type={reveal ? "text" : "password"} dir="ltr" value={key}
                  placeholder="army_…" autoComplete="off" autoCapitalize="none" spellCheck={false}
                  onChange={(event) => setKey(event.currentTarget.value)} aria-describedby="key-hint" required />
                <button type="button" className="icon-btn" aria-label={reveal ? t.hide : t.reveal} aria-pressed={reveal}
                  onClick={() => setReveal(!reveal)}>{reveal ? <EyeOff size={17} /> : <Eye size={17} />}</button>
              </div>
              <p id="key-hint" className="hint">{t.keyHint}</p>
              <label className="checkbox"><input type="checkbox" checked={remember} onChange={(event) => setRemember(event.currentTarget.checked)} />{t.remember}</label>
              <button className="primary connect-button" type="submit" disabled={Boolean(busy) || !key.trim()}>
                {busy === "connect" ? <LoaderCircle className="spin" size={17} /> : <Plug size={17} aria-hidden="true" />}
                {busy === "connect" ? t.connecting : t.connect}<DirectionalArrow className="edge-arrow" size={17} aria-hidden="true" />
              </button>
            </form>
          </section>
          <section className="route-panel" aria-label={t.connectionPath}>
            <div className="route-header"><Radio size={16} aria-hidden="true" />{t.connectionPath}</div>
            <ol>
              <li><div className="route-symbol"><KeyRound size={21} /></div><strong>{t.thisApp}</strong></li>
              <li className="route-core"><div className="route-symbol"><Box size={22} /></div><strong>{t.choose}</strong></li>
              <li><div className="route-symbol"><Terminal size={22} /></div><strong dir="ltr">{t.code}</strong></li>
            </ol>
          </section>
        </div>}

        {page === "models" && view && <>
          <div className="page-heading">
            <div><h1>{t.catalog}</h1><p className="intro">{t.catalogNote}</p></div>
            <button type="button" className="secondary compact" onClick={() => void run("refresh", () => invoke<View>("refresh"), setView)} disabled={Boolean(busy)}>
              <RefreshCw size={16} className={busy === "refresh" ? "spin" : ""} aria-hidden="true" />{t.refresh}
            </button>
          </div>
          {view.storageWarning && <p className="feedback warning"><LockKeyhole size={17} aria-hidden="true" />{t.memoryWarning}</p>}
          <div className="workspace-grid">
            <section className="catalog" aria-label={t.catalog}>
              <div className="catalog-controls">
                <div className="search"><Search size={17} aria-hidden="true" /><input value={query} onChange={(event) => setQuery(event.currentTarget.value)} placeholder={t.search} aria-label={t.search} /></div>
                <label className="group-select">
                  <Layers3 size={15} aria-hidden="true" />
                  <select value={group} aria-label={t.group} disabled={Boolean(view.key.group) || Boolean(busy)} onChange={(event) => { setGroup(event.currentTarget.value); setSelected(""); }}>
                    {!view.key.group && <option value="">{t.allGroups}</option>}
                    {(view.key.group ? [view.key.group] : groups).map((value) => <option dir="ltr" key={value} value={value}>{value}</option>)}
                  </select>
                  <ChevronDown size={14} aria-hidden="true" />
                </label>
              </div>
              {visible.length ? <ul className="model-list">
                {visible.map((item) => {
                  const itemGroup = group || (item.groups.length === 1 ? item.groups[0] : "");
                  return <li key={item.id}>
                    <button className={"model-row " + (item.id === selected ? "chosen" : "")} type="button"
                      onClick={() => { setSelected(item.id); setError(null); setNotice(null); }} aria-pressed={selected === item.id} disabled={Boolean(busy)}>
                      <span className="model-icon">{isText(item) ? <Braces size={18} aria-hidden="true" /> : <Layers3 size={18} aria-hidden="true" />}</span>
                      <span className="model-name"><bdi>{item.id}</bdi><small><bdi>{item.owned_by}</bdi></small></span>
                      <Badge state={phase(view, item, itemGroup)} t={t} />
                    </button>
                  </li>;
                })}
              </ul> : <div className="empty"><Search size={24} aria-hidden="true" /><strong>{t.noModels}</strong><p>{view.models.length ? t.searchHint : t.emptyModels}</p></div>}
            </section>
            <section className={"selection " + (model ? "highlight" : "")} aria-label={t.selection}>
              <div className="selection-header"><CodeXml size={17} aria-hidden="true" /><h2>{t.selection}</h2></div>
              {model ? <>
                <div className="selected-name"><bdi>{model.id}</bdi></div>
                <Badge state={state} t={t} />
                <p className="hint">{!isText(model) ? t.imageOnlyDescription : !modelGroup ? t.groupNeeded
                  : state === "experimental" ? t.experimentalDescription : verified ? t.verifiedDescription : t.untestedDescription}</p>
                {modelGroup && isText(model) && <div className="selection-actions">
                  {verified && !canLaunch && <p className="hint setup-hint">{t.setupHint}</p>}
                  {verified && <button className="primary" type="button" disabled={Boolean(busy)} onClick={launch}>
                    {busy === "open" ? <LoaderCircle size={17} className="spin" /> : <ArrowUpRight size={17} aria-hidden="true" />}
                    {busy === "open" ? t.opening : canLaunch ? t.open : t.setup}
                  </button>}
                  <button className={verified ? "secondary" : "primary"} type="button" disabled={Boolean(busy)} onClick={test}>
                    {busy === "test" ? <LoaderCircle size={17} className="spin" /> : <Activity size={17} aria-hidden="true" />}
                    {busy === "test" ? t.testing : verified ? t.retest : t.test}
                  </button>
                </div>}
              </> : <div className="selection-empty"><Box size={26} aria-hidden="true" /><p>{t.noSelection}</p></div>}
              {active && <button type="button" className="text-button stop" disabled={Boolean(busy)}
                onClick={() => void run("stop", () => invoke("stop_ide"), () => { setActive(false); setNotice("stopped"); })}>
                <X size={15} aria-hidden="true" />{t.stop}
              </button>}
            </section>
          </div>
        </>}

        {page === "integration" && <div className="settings">
          <div className="page-heading"><div><h1>{t.ideTitle}</h1><p className="intro">{t.ideBody}</p></div></div>
          <div className="settings-list">
            <Setting icon={<Monitor size={20} />} title={t.editor}
              description={executable || ide?.executable ? <code dir="ltr">{executable || ide?.executable}</code> : t.missing}>
              {executable && <button type="button" className="text-button" onClick={() => setExecutable(null)}>{t.automatic}</button>}
              <button type="button" className="secondary" disabled={Boolean(busy)} onClick={() => selectPath(false)}>{t.find}</button>
            </Setting>
            <Setting icon={<Terminal size={20} />} title={t.extension}
              description={ide?.extensionSupported ? <code dir="ltr">{ide.extensionVersion}</code> : ide?.extensionVersion ? t.extensionOld : t.extensionMissing}>
              <button type="button" className="secondary" disabled={Boolean(busy)} onClick={() => void run("ide", () => invoke<Ide>("inspect_ide"), setIde)}>{t.recheck}</button>
            </Setting>
            <Setting icon={<FolderOpen size={20} />} title={t.workspace}
              description={workspace ? <code dir="ltr">{workspace}</code> : t.workspaceEmpty}>
              {workspace && <button type="button" className="text-button" onClick={() => setWorkspace(null)}>{t.clearFolder}</button>}
              <button type="button" className="secondary" disabled={Boolean(busy)} onClick={() => selectPath(true)}>{t.folder}</button>
            </Setting>
          </div>
          {view && <>
            <UsagePanel view={view} t={t} language={language} />
            <Setting icon={<LockKeyhole size={20} />} title={t.storage} description={view.remembered ? t.stored : t.memory}>
              <button className="secondary disconnect" type="button" disabled={Boolean(busy)} onClick={disconnect}>{t.disconnect}</button>
            </Setting>
          </>}
        </div>}

        {page === "diagnostics" && <>
          <div className="page-heading">
            <div><h1>{t.diagnosisTitle}</h1><p className="intro">{t.diagnosisBody}</p></div>
            <button type="button" className="secondary compact" disabled={Boolean(busy)} onClick={() => void run("log", () => invoke<Diagnostic[]>("diagnostics"), setEntries)}>
              <RefreshCw size={16} aria-hidden="true" />{t.diagnosisRefresh}
            </button>
          </div>
          <section className="settings-list" aria-label={t.diagnosisTitle}>
            {entries.length ? entries.map((entry, index) => <div className="log-row" key={entry.at + index}>
              <Activity size={18} aria-hidden="true" />
              <div><strong>{message(language, entry.code, entry.code)}</strong><small><bdi>{entry.model}</bdi>
                {entry.requestId && <> · <code dir="ltr">{entry.requestId}</code></>}</small></div>
              <time dateTime={entry.at}>{new Date(entry.at).toLocaleTimeString(language === "ar" ? "ar-EG" : "en", { hour: "2-digit", minute: "2-digit" })}</time>
            </div>) : <div className="empty"><Activity size={25} aria-hidden="true" /><p>{busy === "log" ? t.loading : t.diagnosisEmpty}</p></div>}
          </section>
        </>}
      </main>
    </div>
  </div>;
}

function Setting({ icon, title, description, children }: { icon: ReactNode; title: string; description: ReactNode; children: ReactNode }) {
  return <div className="setting">
    <span className="setting-icon" aria-hidden="true">{icon}</span>
    <div className="setting-description"><strong>{title}</strong><span>{description}</span></div>
    <div className="setting-actions">{children}</div>
  </div>;
}

function UsagePanel({ view, t, language }: { view: View; t: Copy; language: Language }) {
  const numbers = new Intl.NumberFormat(language === "ar" ? "ar-EG" : "en");
  const { usage, limits } = view.key;
  const stats = [
    [t.used, usage.monthly_tokens_used, null],
    [t.remaining, usage.monthly_tokens_remaining, null],
    [t.reserved, usage.monthly_tokens_reserved, null],
    [t.rpm, usage.requests_last_minute, limits.requests_per_minute],
    [t.concurrent, usage.running_requests, limits.concurrent_requests],
    [t.monthlyLimit, limits.monthly_tokens, null],
  ] as const;
  return <details className="usage" id="key-usage">
    <summary><Activity size={18} aria-hidden="true" /><strong>{t.usage}</strong><ArrowDown size={16} aria-hidden="true" /></summary>
    <p>{t.usageDescription}</p>
    <dl>{stats.map(([label, amount, limit]) => <div key={label}><dt>{label}</dt>
      <dd>{amount === null ? t.unlimited : numbers.format(amount)}{limit !== null && <> / {numbers.format(limit)}</>}</dd></div>)}
      {usage.resets_at && <div><dt>{t.resets}</dt><dd><time dateTime={usage.resets_at}>{new Date(usage.resets_at).toLocaleDateString(language === "ar" ? "ar-EG" : "en")}</time></dd></div>}
    </dl>
  </details>;
}

createRoot(document.getElementById("root")!).render(<App />);
