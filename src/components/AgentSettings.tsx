// Settings rows for agents driving agents (plan-21 tasks 8 to 10): the
// "Agents may start agents" switch, optional hooks that report an agent's
// state exactly, and the one line that tells agents about `vl`. Nothing is
// written to an agent's files without a click here.
import { homeDir } from "@tauri-apps/api/path";
import { useCallback, useEffect, useState } from "react";
import { PANE_CAP } from "../layout/tree";
import { tilde } from "../paths";
import { selectActive, useProjects } from "../projects/store";
import {
  addSkillLine,
  integrationStatus,
  setIntegration,
  skillLinePresent,
  type IntegrationStatus,
} from "../pty";
import { useSettings } from "../settings/store";
import { useUi } from "../ui";

/** Mirrors `SKILL_LINE` in src-tauri/src/lib.rs. */
export const SKILL_LINE = "Inside Veal (`$VEAL_SESSION` set) run `vl --skill` for orchestration.";

const HOOK_KINDS = ["claude", "codex"] as const;
type HookKind = (typeof HOOK_KINDS)[number];
const HOOK_LABEL: Record<HookKind, string> = { claude: "Claude Code", codex: "Codex" };

function join(dir: string, ...parts: string[]): string {
  return [dir.replace(/[\\/]+$/, ""), ...parts].join("\\");
}

function HookRow({ kind }: { kind: HookKind }) {
  const [status, setStatus] = useState<IntegrationStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const showToast = useUi((s) => s.showToast);
  const refresh = useCallback(() => {
    integrationStatus(kind).then(setStatus, (e) => console.warn("integration_status", e));
  }, [kind]);
  useEffect(refresh, [refresh]);
  if (!status) return null;
  const toggle = () => {
    setBusy(true);
    setIntegration(kind, !status.installed)
      .then((said) => showToast(said), (e) => showToast(String(e)))
      .finally(() => {
        setBusy(false);
        refresh();
      });
  };
  return (
    <div className="srow wide">
      <div className="lbl">
        <b>{HOOK_LABEL[kind]} hooks</b>
        <span>
          {status.installed ? "Installed" : "Not installed"} in <span className="mono">{tilde(status.path)}</span>. Reports
          idle, working and blocked exactly; a copy of the file is kept.
        </span>
        <details>
          <summary>What it adds</summary>
          <pre className="mono hook-preview">{status.preview}</pre>
        </details>
      </div>
      <button className="btn" disabled={busy} onClick={toggle}>
        {status.installed ? "Remove" : "Install"}
      </button>
    </div>
  );
}

function SkillLineRow() {
  const active = useProjects(selectActive);
  const showToast = useUi((s) => s.showToast);
  const [home, setHome] = useState<string | null>(null);
  const [target, setTarget] = useState("");
  const [present, setPresent] = useState<boolean | null>(null);
  useEffect(() => {
    homeDir().then(setHome, () => {});
  }, []);
  const targets: Array<[string, string]> = [];
  if (home) {
    targets.push([join(home, ".claude", "CLAUDE.md"), "Your CLAUDE.md (every project)"]);
    targets.push([join(home, ".codex", "AGENTS.md"), "Your AGENTS.md (every project)"]);
  }
  if (active) {
    targets.push([join(active.path, "CLAUDE.md"), `${active.name}/CLAUDE.md`]);
    targets.push([join(active.path, "AGENTS.md"), `${active.name}/AGENTS.md`]);
  }
  const chosen = target || targets[0]?.[0] || "";
  useEffect(() => {
    if (!chosen) return;
    setPresent(null);
    skillLinePresent(chosen).then(setPresent, () => setPresent(false));
  }, [chosen]);
  return (
    <div className="srow wide">
      <div className="lbl">
        <b>Tell agents about vl</b>
        <span>
          Adds one line to the file you pick: <span className="mono">{SKILL_LINE}</span>
        </span>
      </div>
      <div className="row-actions">
        <select value={chosen} onChange={(e) => setTarget(e.target.value)} disabled={targets.length === 0}>
          {targets.map(([path, label]) => (
            <option key={path} value={path} title={path}>
              {label}
            </option>
          ))}
        </select>
        <button
          className="btn"
          disabled={!chosen || present !== false}
          onClick={() =>
            addSkillLine(chosen).then(
              () => {
                setPresent(true);
                showToast(`Added to ${tilde(chosen)}`);
              },
              (e) => showToast(String(e)),
            )
          }
        >
          {present ? "Added" : "Add line"}
        </button>
      </div>
    </div>
  );
}

export function AgentSettings() {
  const agentsMayStart = useSettings((s) => s.agentsMayStart);
  const setAgentsMayStart = useSettings((s) => s.setAgentsMayStart);
  const notifyAgents = useSettings((s) => s.notifyAgents);
  const setNotifyAgents = useSettings((s) => s.setNotifyAgents);
  const composeBar = useSettings((s) => s.composeBar);
  const setComposeBar = useSettings((s) => s.setComposeBar);
  return (
    <>
      <div className="srow wide">
        <div className="lbl">
          <b>Compose bar</b>
          <span>
            A text box pinned under each agent's terminal, so you can scroll back through its output while you type the next
            prompt. Enter sends, Shift+Enter adds a line. Ctrl+Shift+E opens it in any pane, a shell's too. Off: no pane has
            one, and Ctrl+Shift+E reaches the terminal.
          </span>
        </div>
        <label>
          <input type="checkbox" checked={composeBar} onChange={(e) => setComposeBar(e.target.checked)} /> Enabled
        </label>
      </div>
      <div className="srow wide">
        <div className="lbl">
          <b>Notify when an agent needs you</b>
          <span>
            A Windows notification when an agent finishes or waits for an answer while you are looking elsewhere. Click it
            to go to that pane.
          </span>
        </div>
        <label>
          <input type="checkbox" checked={notifyAgents} onChange={(e) => setNotifyAgents(e.target.checked)} /> Enabled
        </label>
      </div>
      <div className="srow wide">
        <div className="lbl">
          <b>Agents may start agents</b>
          <span>
            An agent in a pane can run <span className="mono">vl</span> to start other agents beside it, prompt them and stop
            them, up to {PANE_CAP} panes in all. Agents it starts cannot start their own, get its permission mode or a stricter
            one, and show who started them. Off: agents can still read panes.
          </span>
        </div>
        <label>
          <input type="checkbox" checked={agentsMayStart} onChange={(e) => setAgentsMayStart(e.target.checked)} /> Enabled
        </label>
      </div>
      {HOOK_KINDS.map((k) => (
        <HookRow key={k} kind={k} />
      ))}
      <SkillLineRow />
    </>
  );
}
