import { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { ArrowDownToLine, LoaderCircle, RefreshCw } from "lucide-react";

type Available = { version: string; canInstall: boolean };
type Progress =
  | { event: "downloading"; received: number; total: number | null }
  | { event: "installing" };

export function useAppUpdate() {
  const [available, setAvailable] = useState<Available | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [status, setStatus] = useState("");
  const busy = useRef(false);

  const check = useCallback(async (manual = false) => {
    if (busy.current) return;
    busy.current = true;
    setChecking(true);
    try {
      const update = await invoke<Available | null>("check_update");
      setAvailable(update);
      setStatus(manual && !update ? "You’re up to date." : "");
    } catch {
      if (manual) setStatus("Couldn’t check for updates. Try again shortly.");
    } finally {
      busy.current = false;
      setChecking(false);
    }
  }, []);

  useEffect(() => {
    const startup = window.setTimeout(() => void check(), 2500);
    const interval = window.setInterval(() => void check(), 4 * 60 * 60 * 1000);
    return () => {
      window.clearTimeout(startup);
      window.clearInterval(interval);
    };
  }, [check]);

  async function install() {
    if (!available || busy.current) return;
    busy.current = true;
    setStatus("");
    if (available.canInstall) setInstalling(true);
    try {
      if (!available.canInstall) {
        await invoke("open_releases");
        return;
      }
      const channel = new Channel<Progress>(setProgress);
      await invoke("apply_update", { progress: channel });
    } catch {
      setStatus(available.canInstall ? "The update couldn’t be installed. Try again."
        : "Couldn’t open the releases page.");
    } finally {
      busy.current = false;
      setInstalling(false);
      setProgress(null);
    }
  }

  return { available, checking, installing, progress, status, check, install };
}

export function UpdateActions({ state, disabled, settings = false }: {
  state: ReturnType<typeof useAppUpdate>;
  disabled: boolean;
  settings?: boolean;
}) {
  const { available, checking, installing, progress, status, check, install } = state;
  const percent = progress?.event === "downloading" && progress.total
    ? Math.min(100, Math.floor(progress.received / progress.total * 100)) : null;
  const installLabel = progress?.event === "installing" ? "Installing update…"
    : percent === null ? "Downloading update…" : `Downloading ${percent}%`;

  return <div className="update-actions">
    {available && <button className="secondary update-button" type="button" disabled={disabled || checking || installing} onClick={() => void install()}>
      {installing ? <LoaderCircle size={16} className="spin" aria-hidden="true" /> : <ArrowDownToLine size={16} aria-hidden="true" />}
      {installing ? installLabel : `${available.canInstall ? "Update to" : "Download"} v${available.version}`}
    </button>}
    {settings && <button className="secondary" type="button" disabled={disabled || checking || installing} onClick={() => void check(true)}>
      <RefreshCw size={15} className={checking ? "spin" : ""} aria-hidden="true" />{checking ? "Checking…" : "Check for updates"}
    </button>}
    {status && (settings || available) && <small role="status">{status}</small>}
  </div>;
}
