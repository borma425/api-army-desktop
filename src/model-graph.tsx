import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Box, ChevronDown, Image, Layers3, Network } from "lucide-react";
import type { Copy, Language } from "./copy";
import claude from "./providers/claude-64.png";
import codex from "./providers/codex-64.png";
import gemini from "./providers/gemini-64.png";
import grok from "./providers/grok-64.png";

export type Model = { id: string; owned_by: string; output_modalities: string[]; groups: string[] };
export type ModelSelection = { id: string; group: string };
type Branch = { provider: string; models: Model[] };
type GraphGroup = { group: string; branches: Branch[] };
type Wire = { path: string; active: boolean };
type GraphProps = {
  models: Model[];
  groupFilter: string;
  selection: ModelSelection | null;
  searching: boolean;
  disabled: boolean;
  t: Copy;
  language: Language;
  numbers: Intl.NumberFormat;
  onSelect: (selection: ModelSelection) => void;
};

const PREVIEW_SIZE = 2;
const providers = new Map([
  ["anthropic", { name: "Anthropic", icon: claude }],
  ["google", { name: "Gemini", icon: gemini }],
  ["openai", { name: "OpenAI", icon: codex }],
  ["xai", { name: "xAI", icon: grok }],
]);

function providerName(provider: string) {
  return providers.get(provider)?.name ?? provider;
}

function ProviderIcon({ provider }: { provider: string }) {
  const icon = providers.get(provider)?.icon;
  return <span className="graph-icon" aria-hidden="true">{icon ? <img src={icon} width="20" height="20" alt="" /> : <Layers3 size={16} />}</span>;
}

function createGroups(models: Model[], groupFilter: string): GraphGroup[] {
  const grouped = new Map<string, Map<string, Model[]>>();
  for (const model of models) {
    for (const group of new Set(model.groups.length ? model.groups : [""])) {
      if (groupFilter && group !== groupFilter) continue;
      let branches = grouped.get(group);
      if (!branches) {
        branches = new Map();
        grouped.set(group, branches);
      }
      const branch = branches.get(model.owned_by);
      if (branch) branch.push(model);
      else branches.set(model.owned_by, [model]);
    }
  }
  return [...grouped].sort(([first], [second]) => first.localeCompare(second, undefined, { numeric: true }))
    .map(([group, branches]) => ({ group, branches: [...branches].map(([provider, items]) => ({ provider, models: items })) }));
}

function measureWires(graph: HTMLElement): Wire[] {
  const root = graph.querySelector<HTMLElement>("[data-graph-root]");
  const layer = graph.querySelector(".graph-wires");
  if (!root || !layer) return [];
  const bounds = layer.getBoundingClientRect();
  const style = getComputedStyle(graph);
  const rtl = style.direction === "rtl";
  const vertical = style.getPropertyValue("--graph-axis").trim() === "vertical";
  const wires: Wire[] = [];

  function connect(from: HTMLElement, to: HTMLElement, active: boolean) {
    const start = from.getBoundingClientRect();
    const end = to.getBoundingClientRect();
    const startSide = rtl ? start.right : start.left;
    const x1 = (vertical ? startSide + (rtl ? -14 : 14) : (rtl ? start.left : start.right)) - bounds.left;
    const x2 = (rtl ? end.right : end.left) - bounds.left;
    const y1 = (vertical ? start.bottom : start.top + start.height / 2) - bounds.top;
    const y2 = end.top + end.height / 2 - bounds.top;
    const middle = (x1 + x2) / 2;
    const curve = vertical ? `${x1} ${y2}, ${x1} ${y2}` : `${middle} ${y1}, ${middle} ${y2}`;
    wires.push({ path: `M ${x1} ${y1} C ${curve}, ${x2} ${y2}`, active });
  }

  for (const branch of graph.querySelectorAll<HTMLElement>("[data-graph-branch]")) {
    const provider = branch.querySelector<HTMLElement>("[data-graph-provider]");
    if (!provider) continue;
    connect(root, provider, branch.hasAttribute("data-active"));
    for (const model of branch.querySelectorAll<HTMLElement>("[data-graph-model]")) {
      if (model.getClientRects().length) connect(provider, model, model.getAttribute("aria-pressed") === "true");
    }
  }
  return wires;
}

function toggle(set: ReadonlySet<string>, key: string): Set<string> {
  const next = new Set(set);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  return next;
}

function GroupGraph({ section, selection, searching, disabled, t, language, numbers, onSelect }: Omit<GraphProps, "models" | "groupFilter"> & { section: GraphGroup }) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [wires, setWires] = useState<Wire[]>([]);
  const canvas = useRef<HTMLElement>(null);
  const heading = useId();
  const { group, branches } = section;
  const selectedId = selection?.group === group ? selection.id : undefined;
  const onlyProvider = branches.length === 1 ? branches[0].provider : "";

  useLayoutEffect(() => {
    const graph = canvas.current;
    if (!graph) return;
    let frame = 0;
    function redraw() {
      if (graph) setWires(measureWires(graph));
    }
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(redraw);
    });
    observer.observe(graph);
    for (const node of graph.querySelectorAll("[data-graph-branch]")) observer.observe(node);
    redraw();
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [section, selectedId, searching, collapsed, expanded, language]);

  return <section className="graph-group" ref={canvas} aria-labelledby={heading}>
    <svg className="graph-wires" aria-hidden="true" focusable="false">
      {wires.map((wire, index) => <path key={index} d={wire.path} className={wire.active ? "active" : undefined} />)}
    </svg>
    <h2 className="graph-node graph-root" id={heading} data-graph-root data-active={selectedId !== undefined || undefined}>
      {onlyProvider ? <ProviderIcon provider={onlyProvider} /> : <span className="graph-icon"><Network size={16} aria-hidden="true" /></span>}
      <span className="graph-label">
        <strong><bdi>{group || t.ungrouped}</bdi></strong>
        {onlyProvider && <small><bdi>{providerName(onlyProvider)}</bdi></small>}
      </span>
    </h2>
    <ul className="graph-branches">
      {branches.map(({ provider, models }, index) => {
        const active = models.find((model) => model.id === selectedId);
        const branchKey = (searching ? "search:" : "catalog:") + provider;
        const closed = collapsed.has(branchKey);
        const showAll = searching || expanded.has(provider);
        const preview = models.slice(0, PREVIEW_SIZE);
        if (active && !preview.includes(active)) preview.push(active);
        const remaining = models.length - preview.length;
        const listId = `${heading}-branch-${index}`;
        return <li className="graph-branch" data-graph-branch data-active={Boolean(active) || undefined} key={provider}>
          <button type="button" className="graph-node graph-provider" data-graph-provider
            aria-expanded={!closed} aria-controls={listId} onClick={() => setCollapsed((state) => toggle(state, branchKey))}>
            <ProviderIcon provider={provider} />
            <span className="graph-label"><strong><bdi>{providerName(provider)}</bdi></strong>
              <small>{(models.length === 1 ? t.oneBranchModel : t.branchModels).replace("{count}", numbers.format(models.length))}</small></span>
            <ChevronDown className="graph-chevron" size={16} aria-hidden="true" />
          </button>
          <div className="graph-leaves" id={listId} hidden={closed}>
            <ul className="graph-models" id={`${listId}-models`}>
              {(showAll ? models : preview).map((model) => <li key={model.id}>
                <button type="button" className="graph-node graph-model" data-graph-model
                  aria-label={model.id} aria-pressed={model.id === selectedId} title={model.id}
                  disabled={disabled} onClick={() => onSelect({ id: model.id, group })}>
                  <span className="graph-icon">{model.output_modalities.includes("text") ? <Box size={15} aria-hidden="true" /> : <Image size={15} aria-hidden="true" />}</span>
                  <strong><bdi>{model.id.startsWith(provider + "/") ? model.id.slice(provider.length + 1) : model.id}</bdi></strong>
                </button>
              </li>)}
            </ul>
            {!searching && remaining > 0 && <button className="graph-more" type="button" aria-expanded={showAll}
              aria-controls={`${listId}-models`} onClick={() => setExpanded((state) => toggle(state, provider))}>
              <ChevronDown size={14} aria-hidden="true" />
              {showAll ? t.fewerModels : (remaining === 1 ? t.oneMoreModel : t.moreModels).replace("{count}", numbers.format(remaining))}
            </button>}
          </div>
        </li>;
      })}
    </ul>
  </section>;
}

export function ModelGraph({ models, groupFilter, ...props }: GraphProps) {
  const sections = useMemo(() => createGroups(models, groupFilter), [models, groupFilter]);
  return <div className="model-graph">
    {sections.map((section) => <GroupGraph key={section.group} section={section} {...props} />)}
  </div>;
}
