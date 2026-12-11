import { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { ArrowDownToLine, LoaderCircle, RefreshCw } from "lucide-react";

type Available = { version: string; canInstall: boolean; notes: string | null };
type Progress =
  | { event: "downloading"; received: number; total: number | null }
  | { event: "installing" };

const UPDATE_INTERVAL = 60 * 60 * 1000;
const updateErrorMessages: Record<string, string> = {
  update_approval_failed: "The package installer couldn’t finish. Approve the administrator prompt or install the package from Downloads.",
  update_download_failed: "The update couldn’t be downloaded. Check your connection and try again.",
  update_manual: "In-app installation is unavailable on this system. Open Downloads to install the signed package.",
  update_verification_failed: "The update package couldn’t be verified. Open Downloads to check the release.",
};

export function useAppUpdate(onInstallFailure: () => void) {
  const [available, setAvailable] = useState<Available | null>(null);
  const [laterVersion, setLaterVersion] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [status, setStatus] = useState("");
  const busy = useRef(false);
  const control = useRef<HTMLButtonElement>(null);

  const check = useCallback(async (manual = false) => {
    if (busy.current) return;
    busy.current = true;
    setChecking(true);
    if (manual) setStatus("");
    try {
      const update = await invoke<Available | null>("check_update");
      setAvailable(update);
      if (update) {
        setStatus("");
        if (manual) setLaterVersion(null);
      } else if (manual) {
        setStatus("You’re up to date.");
      }
    } catch {
      if (manual) setStatus("Couldn’t check for updates. Try again shortly.");
    } finally {
      busy.current = false;
      setChecking(false);
    }
  }, []);

  useEffect(() => {
    const startup = window.setTimeout(() => void check(), 2500);
    const interval = window.setInterval(() => void check(), UPDATE_INTERVAL);
    return () => {
      window.clearTimeout(startup);
      window.clearInterval(interval);
    };
  }, [check]);

  function later() {
    if (!available || busy.current) return;
    setLaterVersion(available.version);
    setStatus("");
    control.current?.focus();
  }

  async function install(openDownloads = false) {
    if (!available || busy.current) return;
    const downloadManually = openDownloads || !available.canInstall;
    busy.current = true;
    setStatus("");
    setInstalling(!downloadManually);
    try {
      if (downloadManually) {
        await invoke("open_releases", { version: available.version });
        return;
      }
      const channel = new Channel<Progress>(setProgress);
      await invoke("apply_update", { version: available.version, progress: channel });
    } catch (error) {
      const code = error && typeof error === "object" && "code" in error ? String(error.code) : "";
      setStatus(downloadManually ? "Couldn’t open the release page."
        : updateErrorMessages[code] ?? "The update couldn’t be installed. Try again or open Downloads.");
      if (!downloadManually) onInstallFailure();
    } finally {
      busy.current = false;
      setInstalling(false);
      setProgress(null);
    }
  }

  const showOffer = available !== null && available.version !== laterVersion;
  function open() {
    if (!available) {
      void check(true);
    } else if (showOffer) {
      later();
    } else {
      setLaterVersion(null);
    }
  }

  return { available, checking, installing, progress, status, showOffer, control, open, later, install };
}

type UpdateProps = { state: ReturnType<typeof useAppUpdate>; disabled: boolean };

export function UpdateControl({ state, disabled }: UpdateProps) {
  const { available, checking, installing, showOffer, control, open } = state;
  const label = checking ? "Checking for updates" : available ? "Update available" : "Check for updates";
  return <button ref={control} type="button" className={available ? "secondary update-control ready" : "secondary update-control"}
    aria-label={label} title={label} aria-expanded={available ? showOffer : undefined}
    aria-controls={showOffer ? "app-update" : undefined} disabled={disabled || checking || installing} onClick={open}>
    {available ? <ArrowDownToLine size={16} aria-hidden="true" /> : <RefreshCw size={15} className={checking ? "spin" : ""} aria-hidden="true" />}
    <span>{checking ? "Checking…" : available ? label : "Updates"}</span>
  </button>;
}

export function UpdateOffer({ state, disabled }: UpdateProps) {
  const { available, checking, installing, progress, status, showOffer, later, install } = state;
  if (!available || !showOffer) {
    return status ? <p className="feedback" role="status">{status}</p> : null;
  }

  const notes = available.notes?.trim() ?? "";
  const lines = notes.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  const bullets = lines.length > 0 && lines.every((line) => /^[-*]\s/.test(line));
  const downloading = installing && available.canInstall;
  const total = progress?.event === "downloading" ? progress.total : null;
  const received = progress?.event === "downloading" ? progress.received : 0;
  const percent = total ? Math.min(100, Math.floor(received / total * 100)) : null;
  const activity = progress?.event === "installing" ? "Installing update…"
    : percent === null ? "Downloading update…" : `Downloading ${percent}%`;

  return <section className="update-offer" id="app-update" aria-labelledby="app-update-title">
    <div className="update-offer-heading">
      <span className="update-offer-icon" aria-hidden="true"><ArrowDownToLine size={20} /></span>
      <div>
        <h2 id="app-update-title" aria-live="polite">API Army v{available.version} is available</h2>
        <p>{available.canInstall ? "Install the signed update and restart API Army." : "Download the signed package and install it with your system package manager."}</p>
      </div>
    </div>
    {notes && <div className="update-notes" aria-label="What’s new" role="region">
      <h3>What’s new</h3>
      {bullets
        ? <ul>{lines.map((line, index) => <li key={index}>{line.slice(2)}</li>)}</ul>
        : <p>{notes}</p>}
    </div>}
    {downloading && <div className="update-progress" role="status">
      <span>{activity}</span>
      {progress?.event !== "installing" && <progress aria-label="Update download" value={total ? received : undefined} max={total ?? undefined} />}
    </div>}
    {status && <p className="update-status" role="status">{status}</p>}
    <div className="update-actions">
      <button className="secondary" type="button" disabled={checking || installing} onClick={later}>Later</button>
      {status && available.canInstall && <button className="secondary" type="button"
        disabled={checking || installing} onClick={() => void install(true)}>Open downloads</button>}
      <button className="primary" type="button" disabled={disabled || checking || installing} onClick={() => void install()}>
        {installing ? <LoaderCircle size={16} className="spin" aria-hidden="true" /> : <ArrowDownToLine size={16} aria-hidden="true" />}
        {available.canInstall ? "Install update" : "Open downloads"}
      </button>
    </div>
  </section>;
}
