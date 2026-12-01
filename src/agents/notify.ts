// Desktop notifications when an agent needs the user (plan-22): a turn ended
// in a question or an answer while its pane wasn't in front of them.
// Clicking one brings Veal forward (in Rust) and focuses the pane (here).
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { basename } from "../paths";
import { useLayout } from "../layout/store";
import { panes } from "../layout/tree";
import { projectForCwd, useProjects } from "../projects/store";
import { useSettings } from "../settings/store";
import { useUi } from "../ui";
import { labelFor } from "./events";
import { notificationText, shouldNotify, useAgentStatus } from "./status";
import type { AgentInfo } from "./store";

const paneOf = (key: string) => panes(useLayout.getState().tree).find((p) => p.session === key);

/** The session of the pane the user is looking at, if they are. */
function lookingAt(): string | null {
  const { tree, focused } = useLayout.getState();
  if (useUi.getState().view !== "terminal" || !document.hasFocus()) return null;
  return panes(tree).find((p) => p.id === focused)?.session ?? null;
}

/** An `agent_state` from the daemon: update the status, notify if it calls for it. */
export function noteAgentState(info: AgentInfo): void {
  const { prev, next } = useAgentStatus.getState().apply(info.key, info.state);
  const pane = paneOf(info.key);
  if (!pane) return;
  const ctx = {
    enabled: useSettings.getState().notifyAgents,
    windowFocused: document.hasFocus(),
    paneFocused: lookingAt() === info.key,
  };
  if (!shouldNotify(prev, next, ctx)) return;
  const agent = labelFor(info.key) ?? info.kind ?? "An agent";
  const where = projectForCwd(useProjects.getState().projects, pane.cwd)?.name ?? basename(pane.cwd);
  const { title, body } = notificationText(agent, where, next);
  invoke("agent_notify", { title, body, key: info.key }).catch((e) => console.warn("agent_notify", e));
}

let started = false;

/** Call once, with the agent events. */
export function startNotifications(): void {
  if (started) return;
  started = true;
  // A click on a notification: Rust has raised the window; show the pane.
  void listen<string>("agent-notification", (e) => {
    const pane = paneOf(e.payload);
    if (!pane) return;
    useUi.getState().setView("terminal");
    useLayout.getState().focus(pane.id);
  });
  // Looking at a pane makes its finished turn old news.
  const seen = () => {
    const key = lookingAt();
    if (key) useAgentStatus.getState().seen(key);
  };
  useLayout.subscribe((s, before) => {
    if (s.focused !== before.focused) seen();
  });
  useUi.subscribe((s, before) => {
    if (s.view !== before.view) seen();
  });
  window.addEventListener("focus", seen);
}
