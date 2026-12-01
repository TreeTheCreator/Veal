// The daemon's orchestration events, wired into the page (plan-21 task 8): an
// agent's row updates its badge, a session an agent started gets a pane (the
// grid stays balanced, the child under its parent where that fits), and a
// session an agent stopped loses its pane.
import { useLayout } from "../layout/store";
import { panes } from "../layout/tree";
import { listAgents, listSessions, onAgentState, onSessionAdded, onSessionRemoved, setAgentsMayStart } from "../pty";
import { useSettings } from "../settings/store";
import { useUi } from "../ui";
import { noteAgentState, startNotifications } from "./notify";
import { useAgentStatus } from "./status";
import { startedToast, useAgents } from "./store";

/**
 * What to call the agent in a session, for a badge or a toast: the name it
 * was started with, else the agent detected in its pane, else "a shell".
 * Undefined when no pane shows it.
 */
export function labelFor(sessionKey: string): string | undefined {
  const info = useAgents.getState().byKey.get(sessionKey);
  if (info?.name) return info.name;
  const { tree, agents } = useLayout.getState();
  const pane = panes(tree).find((p) => p.session === sessionKey);
  if (!pane) return undefined;
  return agents.get(pane.id) ?? "a shell";
}

const hasPane = (key: string) => panes(useLayout.getState().tree).some((p) => p.session === key);

/** A live session with no pane: add one, near its parent's, without focus. */
export async function placeSession(key: string): Promise<void> {
  // The window's own panes are in the layout before their shells start.
  if (hasPane(key)) return;
  const s = (await listSessions()).find((x) => x.key === key);
  if (!s || s.exited || hasPane(key)) return;
  const { byKey, parentLabels } = useAgents.getState();
  const info = byKey.get(key);
  const id = useLayout.getState().addSessionPane(key, s.cwd, info?.parent ?? null);
  const { showToast } = useUi.getState();
  if (id === null) {
    showToast(`Pane cap reached: ${info?.name ?? "a session"} runs without a pane`);
  } else if (info?.parent) {
    showToast(startedToast(info, parentLabels.get(key) ?? labelFor(info.parent)));
  }
}

let started = false;

/** Call once, after boot has restored the layout. */
export function startAgentEvents(): void {
  if (started) return;
  started = true;
  startNotifications();
  // `vl agent start --split` still arrives; the balanced grid decides instead.
  void onAgentState((info) => {
    useAgents.getState().set(info, info.parent ? labelFor(info.parent) : undefined);
    noteAgentState(info);
  });
  void onSessionAdded((key) => {
    placeSession(key).catch((e) => console.warn("place session", e));
  });
  void onSessionRemoved((key) => {
    useLayout.getState().closeSession(key);
    useAgents.getState().forget(key);
    useAgentStatus.getState().forget(key);
  });
  listAgents()
    .then((rows) => {
      useAgents.getState().seed(rows);
      useAgentStatus.getState().seed(rows);
    })
    .catch((e) => console.warn("agents_list", e));
  // The daemon holds the setting only while it runs; the bridge sends it again
  // on every connect, from the last value sent here.
  let last = useSettings.getState().agentsMayStart;
  setAgentsMayStart(last).catch((e) => console.warn("agents_set_may_start", e));
  useSettings.subscribe((s) => {
    if (s.agentsMayStart === last) return;
    last = s.agentsMayStart;
    setAgentsMayStart(last).catch((e) => console.warn("agents_set_may_start", e));
  });
}
