// The daemon's agent calls the window makes as the user role.
import { invoke } from "@tauri-apps/api/core";

/**
 * Types `text` into the agent in session `key` and submits it: the daemon's
 * `agent_prompt` (bracketed paste or the kind's soft newline, then CR after
 * its submit gap). Used by the Review view (plan-23) and the compose bar
 * (plan-24).
 */
export function agentPrompt(key: string, text: string): Promise<void> {
  return invoke<void>("agent_prompt", { key, text });
}
