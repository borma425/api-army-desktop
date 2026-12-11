import { useEffect, useId, useMemo, useRef, useState, type FormEvent, type KeyboardEvent, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { Channel, invoke } from "@tauri-apps/api/core";
import { open as pickPath } from "@tauri-apps/plugin-dialog";
import {
  Activity, ArrowDown, ArrowRight, Box, Check,
  ChevronDown, CircleAlert, CodeXml, Eye, EyeOff, FolderOpen, KeyRound,
  Layers3, Link2, LoaderCircle, LockKeyhole, Monitor, Network, Plug, Radio, RefreshCw, Search,
  ShieldCheck, Terminal,
} from "lucide-react";
import "@fontsource-variable/manrope";
import { copy, failureCopy, type Copy } from "./copy";
import { ModelGraph, type Model, type ModelSelection } from "./model-graph";
import { UpdateActions, useAppUpdate } from "./app-update";
import mark from "./mark.svg";
import claudeIcon from "./providers/claude-64.png";
import codexIcon from "./providers/codex-64.png";
import "./style.css";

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
type View = { key: KeyStatus; models: Model[]; verified: Record<string, string[]>; checkedAt: number; remembered: boolean; storageWarning: boolean };
type Ide = { executable: string | null; claudeExecutable: string | null; extensionVersion: string | null; extensionSupported: boolean; codexExecutable: string | null; codexExtensionVersion: string | null };
type Harness = "antigravity" | "claude";
type Failure = { code: string; status: number; retryAfter?: number; requestId?: string };
type Diagnostic = { at: string; model: string; code: string; requestId: string | null };
type Page = "models" | "integration" | "diagnostics";
type Integration = "claude" | "codex";
type UsageRow = { client: string; model: string; requests: number; input: number; output: number; cached: number; cacheWrite: number; estimatedUsd: number | null; unpricedRequests: number };
type Action = "restore" | "connect" | "refresh" | "scan" | Integration | "appearance" | "open" | "disconnect" | "ide" | "log";
type CheckProgress = { tested: number; total: number };

const CATALOG_SYNC_INTERVAL = 15 * 60 * 1000;

function failure(value: unknown): Failure {
  if (typeof value === "object" && value && "code" in value && typeof value.code === "string") {
    return value as Failure;
  }
  return { code: "unknown", status: 500 };
}

function message(code: string, fallback: string) {
  return failureCopy[code] ?? fallback;
}

function IntegrationSwitch({ name, enabled, pending, disabled, onToggle }: {
  name: string;
  enabled: boolean;
  pending: boolean;
  disabled: boolean;
  onToggle: () => void;
}) {
  return <button className="integration-switch" type="button" role="switch" aria-label={name}
    aria-checked={enabled} aria-busy={pending} disabled={disabled} onClick={onToggle}>
    <span className="integration-state" aria-hidden="true">{pending ? copy.working : enabled ? copy.on : copy.off}</span>
    <span className="switch-track" aria-hidden="true"><span /></span>
  </button>;
}

function GroupSelect({ groups, value, disabled, fixed, t, onChange }: {
  groups: string[];
  value: string;
  disabled: boolean;
  fixed: boolean;
  t: Copy;
  onChange: (group: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [active, setActive] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const options = fixed ? [value] : ["", ...groups];
  const current = Math.max(options.indexOf(value), 0);
  const open = expanded && !disabled && !fixed;
  const id = useId();
  const optionId = (index: number) => `${id}-option-${index}`;

  useEffect(() => {
    if (!open) return;
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setExpanded(false);
    }
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);

  useEffect(() => {
    if (open) document.getElementById(`${id}-option-${active}`)?.scrollIntoView({ block: "nearest" });
  }, [active, id, open]);

  function choose(index: number) {
    if (options[index] !== undefined) onChange(options[index]);
    setExpanded(false);
  }

  function handleKey(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.key === "Escape" && open) {
      event.preventDefault();
      event.stopPropagation();
      setExpanded(false);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive(open ? Math.max(0, Math.min(options.length - 1, active + step)) : current);
      setExpanded(true);
    } else if (open && (event.key === "Home" || event.key === "End")) {
      event.preventDefault();
      setActive(event.key === "Home" ? 0 : options.length - 1);
    } else if (open && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      choose(active);
    }
  }

  return <div className="group-select" ref={root}>
    <button className="group-trigger" type="button" role="combobox" disabled={disabled || fixed}
      aria-controls={`${id}-options`} aria-expanded={open} aria-haspopup="listbox"
      aria-labelledby={`${id}-label ${id}-value`} aria-activedescendant={open ? optionId(active) : undefined}
      onBlur={() => setExpanded(false)} onKeyDown={handleKey}
      onClick={() => { setActive(current); setExpanded(!open); }}>
      <span className="group-icon"><Layers3 size={16} aria-hidden="true" /></span>
      <span className="group-value">
        <small id={`${id}-label`}>{t.group}</small>
        <strong id={`${id}-value`}><bdi>{value || t.allGroups}</bdi></strong>
      </span>
      {fixed ? <LockKeyhole className="group-chevron" size={14} aria-hidden="true" />
        : <ChevronDown className="group-chevron" size={16} aria-hidden="true" />}
    </button>
    <ul className="group-options" id={`${id}-options`} role="listbox" aria-labelledby={`${id}-label`} hidden={!open}>
      {options.map((group, index) => <li key={group} id={optionId(index)} role="option"
        aria-selected={value === group} data-active={active === index || undefined}
        onMouseDown={(event) => event.preventDefault()} onClick={() => choose(index)}>
        <Layers3 size={15} aria-hidden="true" />
        <bdi>{group || t.allGroups}</bdi>
        {value === group && <Check size={16} aria-hidden="true" />}
      </li>)}
    </ul>
  </div>;
}

function App() {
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
  const [selected, setSelected] = useState<ModelSelection | null>(null);
  const [query, setQuery] = useState("");
  const [executable, setExecutable] = useState<string | null>(null);
  const [claudeExecutable, setClaudeExecutable] = useState<string | null>(null);
  const [workspace, setWorkspace] = useState<string | null>(null);
  const [claudeEnabled, setClaudeEnabled] = useState(false);
  const [codexEnabled, setCodexEnabled] = useState(false);
  const [claudeAppearance, setClaudeAppearance] = useState<boolean | null>(null);
  const integrationEnabled = claudeEnabled || codexEnabled;
  const scanInFlight = useRef(false);
  const [checkProgress, setCheckProgress] = useState<CheckProgress | null>(null);
  const [usageRequested, setUsageRequested] = useState(false);
  const [entries, setEntries] = useState<Diagnostic[]>([]);
  const t = copy;
  const updates = useAppUpdate();


  useEffect(() => {
    void invoke<Ide>("inspect_ide").then(setIde, () => undefined);
    void invoke<boolean>("claude_enabled").then(setClaudeEnabled, (reason: unknown) => setError(failure(reason)));
    void invoke<boolean>("codex_enabled").then(setCodexEnabled, (reason: unknown) => setError(failure(reason)));
    void invoke<boolean | null>("claude_appearance").then(setClaudeAppearance, () => undefined);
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

  const compatible = useMemo(() => view?.models
    .filter((model) => model.output_modalities.includes("text"))
    .map((model) => ({ ...model, groups: model.groups.filter((group) => view.verified[group]?.includes(model.id)) }))
    .filter((model) => model.groups.length) ?? [], [view]);
  const groups = useMemo(() => [...new Set(compatible.flatMap((model) => model.groups))]
    .sort((first, second) => first.localeCompare(second, undefined, { numeric: true })), [compatible]);
  const numbers = useMemo(() => new Intl.NumberFormat("en"), []);
  const visible = useMemo(() => {
    const term = query.trim().toLowerCase();
    return compatible.filter((model) => (!group || model.groups.includes(group)) &&
      (!term || model.id.toLowerCase().includes(term) || model.owned_by.toLowerCase().includes(term)));
  }, [compatible, group, query]);
  const model = selected ? visible.find((item) => item.id === selected.id && item.groups.includes(selected.group)) : undefined;
  const modelGroup = model && selected?.group;
  const canLaunch = Boolean(ide?.extensionSupported && (ide?.executable || executable));
  const canLaunchClaude = Boolean(ide?.claudeExecutable || claudeExecutable);
  const launchDisabled = Boolean(busy) || updates.installing;

  function filterGroup(next: string) {
    if (next === group) return;
    setGroup(next);
    if (next) setSelected(model?.groups.includes(next) ? { id: model.id, group: next } : null);
  }

  function chooseModel(selection: ModelSelection) {
    setSelected(selection);
    setError(null);
    setNotice(null);
  }

  function acceptConnection(next: View) {
    setGroup(next.key.group ?? "");
    setSelected(null);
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
      setClaudeEnabled(false);
      setCodexEnabled(false);
    });
  }

  function disconnect() {
    void run("disconnect", () => invoke("disconnect"), () => {
      setView(null);
      setClaudeEnabled(false);
      setCodexEnabled(false);
      setPage("models");
      setNotice("disconnected");
    });
  }

  async function checkModels(force: boolean) {
    const progress = new Channel<CheckProgress>(setCheckProgress);
    try {
      const next = await invoke<View>("check_models", { progress, force });
      setView(next);
      setGroup((current) => next.key.group ?? current);
      return next;
    } finally {
      setCheckProgress(null);
      await Promise.all([
        invoke<boolean>("claude_enabled").then(setClaudeEnabled, () => undefined),
        invoke<boolean>("codex_enabled").then(setCodexEnabled, () => undefined),
      ]);
    }
  }

  useEffect(() => {
    if (!integrationEnabled) return;
    let active = true;
    async function sync() {
      if (scanInFlight.current) return;
      scanInFlight.current = true;
      try {
        const next = await invoke<View>("sync_catalog");
        if (active) setView(next);
      } catch {
        // Keep the last catalog visible when the connection is unavailable.
      } finally {
        await Promise.all([
          invoke<boolean>("claude_enabled").then((value) => { if (active) setClaudeEnabled(value); }, () => undefined),
          invoke<boolean>("codex_enabled").then((value) => { if (active) setCodexEnabled(value); }, () => undefined),
        ]);
        scanInFlight.current = false;
      }
    }
    const timer = window.setInterval(() => void sync(), CATALOG_SYNC_INTERVAL);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [integrationEnabled]);

  function scanModels() {
    void run("scan", () => checkModels(true), () => setNotice("scanComplete"));
  }

  function toggleIntegration(client: Integration) {
    if (!view) return;
    const enabled = client === "claude" ? claudeEnabled : codexEnabled;
    void run(client, async () => {
      if (!enabled) await checkModels(false);
      return invoke<boolean>(`set_${client}_enabled`, {
        enabled: !enabled,
        group: modelGroup || null,
        model: model?.id ?? null,
      });
    }, (next) => {
      if (client === "claude") {
        setClaudeEnabled(next);
        setNotice(next ? "claudeOn" : "claudeOff");
      } else {
        setCodexEnabled(next);
        setNotice(next ? "codexOn" : "codexOff");
      }
    });
  }

  function changeAppearance(value: string) {
    const newLook = value === "default" ? null : value === "new";
    void run("appearance", () => invoke("set_claude_appearance", { newLook }), () => {
      setClaudeAppearance(newLook);
      setNotice("appearanceSaved");
    });
  }

  function refreshCatalog() {
    void run("refresh", () => checkModels(false), () => setNotice("catalogSynced"));
  }

  function openClient(harness: Harness) {
    const path = harness === "claude" ? claudeExecutable : executable;
    void run("open", () => invoke("open_client", { harness, executable: path, workspace }), () => {
      setNotice(harness === "claude" ? "cliOpened" : "opened");
    });
  }

  function selectPath(target: Harness | "workspace") {
    const directory = target === "workspace";
    const apply = directory ? setWorkspace : target === "claude" ? setClaudeExecutable : setExecutable;
    void run("ide", () => pickPath({ multiple: false, directory }), (path) => {
      if (typeof path === "string") apply(path);
    });
  }

  function statusBanner() {
    if (error) {
      return <div className="feedback error" role="alert">
        <CircleAlert size={18} aria-hidden="true" />
        <div>{message(error.code, t.simpleError)}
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
    <header className="workbench-bar">
      <div className="workbench-brand">
        <a className="brand" href="#content" onClick={() => go("models")} aria-label="API Army">
          <img src={mark} alt="" width="36" height="36" />
          <span dir="ltr">API <strong>Army</strong></span>
        </a>
        {view && <button className="account" type="button" aria-label={t.usage} title={t.usage} onClick={goUsage}>
          <ShieldCheck size={17} aria-hidden="true" />
          <bdi>{view.key.application}</bdi>
        </button>}
      </div>
      <nav className="navigation" aria-label="Navigation">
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
      <div className="workbench-actions">
        <span className={"connection " + (view ? "up" : "")} role="status">
          <span />{view ? t.live : busy === "restore" ? t.restoring : t.offline}
        </span>
      </div>
    </header>
      <main className="content" id="content" tabIndex={-1}>
        {statusBanner()}
        {updates.available && page !== "integration" && <div className="update-bar"><UpdateActions state={updates} disabled={Boolean(busy)} /></div>}
        {checkProgress && <div className="check-progress" role="status">
          <Activity size={18} aria-hidden="true" />
          <span>{t.checking} <bdi>{numbers.format(checkProgress.tested)} / {numbers.format(checkProgress.total)}</bdi></span>
          <progress aria-label={t.checking} value={checkProgress.tested} max={Math.max(checkProgress.total, 1)} />
        </div>}
        {page === "models" && !view && <div className="onboarding">
          <section className="connect">
            <div className="lead-icon"><KeyRound size={25} aria-hidden="true" /></div>
            <h1>{t.authTitle}</h1>
            <p className="intro">{t.authBody}<bdi dir="ltr" className="brand-reference">Claude Code and Codex.</bdi></p>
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
                {busy === "connect" ? t.connecting : t.connect}<ArrowRight className="edge-arrow" size={17} aria-hidden="true" />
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
          <header className="page-heading workspace-heading">
            <div className="workspace-title">
              <span className="workspace-icon"><Network size={24} aria-hidden="true" /></span>
              <div><h1>{t.catalog}</h1><p className="intro">{t.catalogNote}</p></div>
            </div>
            <div className="workspace-tools">
              <dl className="workspace-counts">
                <div><dt>{t.groupCount}</dt><dd>{numbers.format(groups.length)}</dd></div>
                <div><dt>{t.models}</dt><dd>{numbers.format(compatible.length)}</dd></div>
              </dl>
              <button type="button" className="secondary compact" onClick={refreshCatalog} disabled={Boolean(busy)}>
                <RefreshCw size={16} className={busy === "refresh" ? "spin" : ""} aria-hidden="true" />{t.refresh}
              </button>
            </div>
          </header>
          {view.storageWarning && <p className="feedback warning"><LockKeyhole size={17} aria-hidden="true" />{t.memoryWarning}</p>}
          <div className={model ? "workspace-grid has-selection" : "workspace-grid"}>
            <section className="catalog" aria-label={t.catalog}>
              <div className="catalog-controls">
                <div className="search"><Search size={18} aria-hidden="true" /><input value={query} onChange={(event) => setQuery(event.currentTarget.value)} placeholder={t.search} aria-label={t.search} dir="auto" /></div>
                <GroupSelect groups={groups} value={group} fixed={Boolean(view.key.group)} disabled={Boolean(busy)} t={t} onChange={filterGroup} />
              </div>
              {(group || query.trim()) && <p className="result-count" role="status">{t.filteredCount} <bdi dir="ltr">{numbers.format(visible.length)} / {numbers.format(compatible.length)}</bdi></p>}
              {visible.length ? <ModelGraph models={visible} groupFilter={group} selection={selected} searching={Boolean(query.trim())}
                disabled={Boolean(busy)} t={t} numbers={numbers} onSelect={chooseModel} />
                : <div className="empty">
                  <Search size={24} aria-hidden="true" />
                  <strong>{compatible.length ? t.noModels : t.noCompatible}</strong>
                  <p>{compatible.length ? t.searchHint : view.checkedAt ? t.noCompatibleHint : t.checkHint}</p>
                  {!compatible.length && <button className="secondary" type="button" onClick={scanModels} disabled={launchDisabled}>
                    <Activity size={16} aria-hidden="true" />{t.checkModels}
                  </button>}
                </div>}
            </section>
            {model && <section className="selection highlight" aria-label={t.selection}>
              <div className="selection-header"><CodeXml size={17} aria-hidden="true" /><h2>{t.selection}</h2></div>
              <div className="selected-name"><bdi>{model.id}</bdi></div>
              <div className="selection-meta">
                <span className="badge ready"><Check size={13} aria-hidden="true" />{t.ready}</span>
                {modelGroup && <span className="selection-group"><Layers3 size={14} aria-hidden="true" /><bdi>{modelGroup}</bdi></span>}
              </div>
              <p className="hint">{integrationEnabled ? t.changeModel : t.defaultOnEnable}</p>
              {!integrationEnabled && <button className="secondary" type="button" onClick={() => go("integration")}>
                <Link2 size={16} aria-hidden="true" />{t.integration}
              </button>}
            </section>}
          </div>
        </>}

        {page === "integration" && <div className="settings">
          <div className="page-heading"><div><h1>{t.integration}</h1><p className="intro">{t.integrationIntro}</p></div></div>
          <section className="settings-list integration-panel" aria-labelledby="claude-integration">
            <header className="integration-panel-heading">
              <span className="integration-icon"><img src={claudeIcon} width={26} height={26} alt="" /></span>
              <div>
                <h2 id="claude-integration">{t.code}</h2>
                <p>{!view ? t.connectToEnable : claudeEnabled ? t.activeClaude : t.ideBody}</p>
              </div>
              <IntegrationSwitch name={t.code} enabled={claudeEnabled} pending={busy === "claude"}
                disabled={!view || launchDisabled} onToggle={() => toggleIntegration("claude")} />
            </header>
            <Setting icon={<Terminal size={20} />} title={t.cli}
              description={claudeExecutable || ide?.claudeExecutable ? <code dir="ltr">{claudeExecutable || ide?.claudeExecutable}</code> : t.cliMissing}>
              {claudeExecutable && <button type="button" className="text-button" onClick={() => setClaudeExecutable(null)}>{t.automatic}</button>}
              <button type="button" className="secondary" disabled={launchDisabled} onClick={() => selectPath("claude")}>{t.find}</button>
              <button type="button" className="secondary" disabled={launchDisabled || !canLaunchClaude} onClick={() => openClient("claude")}>{t.openCli}</button>
            </Setting>
            <Setting icon={<Monitor size={20} />} title={t.editor}
              description={executable || ide?.executable ? <code dir="ltr">{executable || ide?.executable}</code> : t.missing}>
              {executable && <button type="button" className="text-button" onClick={() => setExecutable(null)}>{t.automatic}</button>}
              <button type="button" className="secondary" disabled={launchDisabled} onClick={() => selectPath("antigravity")}>{t.find}</button>
              <button type="button" className="secondary" disabled={launchDisabled || !canLaunch} onClick={() => openClient("antigravity")}>{t.open}</button>
            </Setting>
            <Setting icon={<Terminal size={20} />} title={t.extension}
              description={ide?.extensionSupported ? <code dir="ltr">{ide.extensionVersion}</code> : ide?.extensionVersion ? t.extensionOld : t.extensionMissing}>
              <button type="button" className="secondary" disabled={Boolean(busy)} onClick={() => void run("ide", () => invoke<Ide>("inspect_ide"), setIde)}>{t.recheck}</button>
            </Setting>
            {ide?.extensionSupported && <Setting icon={<Monitor size={20} />} title={t.claudeAppearance} description={t.appearanceDescription}>
              <select className="secondary appearance-select" aria-label={t.claudeAppearance} disabled={launchDisabled}
                value={claudeAppearance === null ? "default" : claudeAppearance ? "new" : "classic"}
                onChange={(event) => changeAppearance(event.target.value)}>
                <option value="default">{t.appearanceDefault}</option>
                <option value="new">{t.appearanceNew}</option>
                <option value="classic">{t.appearanceClassic}</option>
              </select>
            </Setting>}
          </section>
          <section className="settings-list integration-panel" aria-labelledby="codex-integration">
            <header className="integration-panel-heading">
              <span className="integration-icon"><img src={codexIcon} width={26} height={26} alt="" /></span>
              <div>
                <h2 id="codex-integration">Codex</h2>
                <p>{!view ? t.connectToEnable : codexEnabled ? t.activeCodex : t.codexBody}</p>
              </div>
              <IntegrationSwitch name="Codex" enabled={codexEnabled} pending={busy === "codex"}
                disabled={!view || launchDisabled} onToggle={() => toggleIntegration("codex")} />
            </header>
            <Setting icon={<Terminal size={20} />} title={t.codexCli}
              description={ide?.codexExecutable ? <code dir="ltr">{ide.codexExecutable}</code> : t.codexCliMissing} />
            <Setting icon={<CodeXml size={20} />} title={t.codexExtension}
              description={ide?.codexExtensionVersion ? <code dir="ltr">{ide.codexExtensionVersion}</code> : t.codexExtensionMissing}>
              <button type="button" className="secondary" disabled={launchDisabled} onClick={() => void run("ide", () => invoke<Ide>("inspect_ide"), setIde)}>{t.recheck}</button>
              <button type="button" className="secondary" disabled={launchDisabled || !(ide?.executable || executable)} onClick={() => openClient("antigravity")}>{t.open}</button>
            </Setting>
          </section>
          <section className="settings-list" aria-label={t.integrationSettings}>
            <Setting icon={<FolderOpen size={20} />} title={t.workspace}
              description={workspace ? <code dir="ltr">{workspace}</code> : t.workspaceEmpty}>
              {workspace && <button type="button" className="text-button" onClick={() => setWorkspace(null)}>{t.clearFolder}</button>}
              <button type="button" className="secondary" disabled={Boolean(busy)} onClick={() => selectPath("workspace")}>{t.folder}</button>
            </Setting>
            {view && <Setting icon={<Activity size={20} />} title={t.modelCheck} description={integrationEnabled ? t.autoCheckHint : t.checkHint}>
              <button type="button" className="secondary" disabled={launchDisabled} onClick={scanModels}>{t.checkModels}</button>
            </Setting>}
          </section>
          <div className="settings-list update-setting">
            <Setting icon={<RefreshCw size={20} />} title={t.updates} description={t.updatesDescription}>
              <UpdateActions state={updates} disabled={Boolean(busy)} settings />
            </Setting>
          </div>
          {view && <>
            <SessionUsage />
            <UsagePanel view={view} t={t} />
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
              <div><strong>{message(entry.code, entry.code)}</strong><small><bdi>{entry.model}</bdi>
                {entry.requestId && <> · <code dir="ltr">{entry.requestId}</code></>}</small></div>
              <time dateTime={entry.at}>{new Date(entry.at).toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit" })}</time>
            </div>) : <div className="empty"><Activity size={25} aria-hidden="true" /><p>{busy === "log" ? t.loading : t.diagnosisEmpty}</p></div>}
          </section>
        </>}
      </main>
  </div>;
}

function Setting({ icon, title, description, children }: { icon: ReactNode; title: string; description: ReactNode; children?: ReactNode }) {
  return <div className="setting">
    <span className="setting-icon" aria-hidden="true">{icon}</span>
    <div className="setting-description"><strong>{title}</strong><span>{description}</span></div>
    {children && <div className="setting-actions">{children}</div>}
  </div>;
}

const usd = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 6 });
const usageNumber = new Intl.NumberFormat("en-US");

function SessionUsage() {
  const [expanded, setExpanded] = useState(false);
  const [rows, setRows] = useState<UsageRow[]>();
  const [unavailable, setUnavailable] = useState(false);
  useEffect(() => {
    if (!expanded) return;
    let active = true;
    function refresh() {
      void invoke<UsageRow[]>("session_usage").then((next) => {
        if (active) {
          setRows(next);
          setUnavailable(false);
        }
      }, () => { if (active) setUnavailable(true); });
    }
    refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [expanded]);

  const priced = rows?.filter((row) => row.estimatedUsd !== null) ?? [];
  const total = priced.reduce((sum, row) => sum + (row.estimatedUsd ?? 0), 0);
  return <details className="usage session-usage" onToggle={(event) => setExpanded(event.currentTarget.open)}>
    <summary><Activity size={18} aria-hidden="true" /><strong>{copy.sessionUsage}</strong>
      {priced.length > 0 && <span className="usage-cost">{usd.format(total)}</span>}
      <ArrowDown size={16} aria-hidden="true" />
    </summary>
    <p>{copy.sessionUsageDescription}</p>
    {unavailable && <p>{copy.sessionUsageUnavailable}</p>}
    {!rows && !unavailable && <p>{copy.loading}</p>}
    {rows?.length === 0 && <p>{copy.sessionUsageEmpty}</p>}
    {rows?.map((row) => <section key={row.client + row.model} className="usage-model">
      <header><div><strong><code>{row.model}</code></strong><small>{row.client} · {usageNumber.format(row.requests)} {row.requests === 1 ? "request" : "requests"}</small></div>
        <span className="usage-cost">{row.estimatedUsd === null ? copy.unpriced : usd.format(row.estimatedUsd)}</span>
      </header>
      <dl>
        <div><dt>{copy.inputTokens}</dt><dd>{usageNumber.format(row.input)}</dd></div>
        <div><dt>{copy.outputTokens}</dt><dd>{usageNumber.format(row.output)}</dd></div>
        {row.cached > 0 && <div><dt>{copy.cachedTokens}</dt><dd>{usageNumber.format(row.cached)}</dd></div>}
        {row.cacheWrite > 0 && <div><dt>{copy.cacheWriteTokens}</dt><dd>{usageNumber.format(row.cacheWrite)}</dd></div>}
        {row.unpricedRequests > 0 && <div><dt>{copy.unpricedRequests}</dt><dd>{usageNumber.format(row.unpricedRequests)}</dd></div>}
      </dl>
    </section>)}
  </details>;
}

function UsagePanel({ view, t }: { view: View; t: Copy }) {
  const numbers = new Intl.NumberFormat("en");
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
      {usage.resets_at && <div><dt>{t.resets}</dt><dd><time dateTime={usage.resets_at}>{new Date(usage.resets_at).toLocaleDateString("en")}</time></dd></div>}
    </dl>
  </details>;
}

createRoot(document.getElementById("root")!).render(<App />);
