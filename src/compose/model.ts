// The compose bar under a terminal pane (plan-24): what its keys do, what a
// shell gets written, when it may send, when it shows, how tall it may grow.
// Pure, so the rules are tested without a terminal.
import type { Status } from "../agents/status";

export type ComposeKeyAction = "send" | "newline" | "blur" | "pageUp" | "pageDown" | "toggle" | "pass";

/** Ctrl+Shift+E: between a pane's terminal and its bar. Shared with xterm's key filter. */
export function isComposeShortcut(e: KeyboardEvent): boolean {
  return e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === "e";
}

/**
 * What a keydown in the bar does. Enter (and Ctrl+Enter) sends, Shift+Enter
 * is a new line, Esc goes back to the terminal, Shift+PageUp/PageDown scroll
 * the terminal. Everything else edits the text as in any text box.
 */
export function composeKeyAction(e: KeyboardEvent): ComposeKeyAction {
  if (isComposeShortcut(e)) return "toggle";
  if (e.altKey || e.metaKey) return "pass";
  if (e.key === "Enter") {
    if (e.isComposing) return "pass";
    return e.shiftKey ? "newline" : "send";
  }
  if (e.key === "Escape" && !e.ctrlKey && !e.shiftKey) return "blur";
  if (e.shiftKey && !e.ctrlKey && e.key === "PageUp") return "pageUp";
  if (e.shiftKey && !e.ctrlKey && e.key === "PageDown") return "pageDown";
  return "pass";
}

/**
 * The bytes a shell pane gets for the bar's text, before the CR that runs it:
 * pasted whole when the program turned on bracketed paste, else typed with
 * its line breaks as CR, as a Ctrl+V paste would be. Mirrors
 * `screens::prompt_bytes` in Rust for the agent path.
 */
export function shellPasteBytes(text: string, bracketed: boolean): string {
  if (bracketed) {
    // A paste-end inside the text would end the paste early.
    return `\x1b[200~${text.split("\x1b[201~").join("")}\x1b[201~`;
  }
  return text.replace(/\r?\n/g, "\r");
}

/** Between the text and the CR that submits it, as its own write (the daemon's `submit_gap`). */
export const SUBMIT_GAP_MS = 80;

export type SendCheck = "ok" | "empty" | "blocked";

/**
 * Whether Enter may send. An agent waiting on a permission prompt or a
 * question would take the pasted text and the CR as its answer.
 */
export function canSend(text: string, status: Status | undefined): SendCheck {
  if (!text.trim()) return "empty";
  if (status === "waiting") return "blocked";
  return "ok";
}

export type Override = "shown" | "hidden" | null;

/**
 * Whether the bar shows. The setting is the master switch: off, no pane has a
 * bar. On, the pane's own choice wins, else agents have one and shells don't.
 */
export function barVisible(agent: string | null, override: Override, setting: boolean, hasSession: boolean): boolean {
  if (!hasSession || !setting) return false;
  if (override) return override === "shown";
  return agent !== null;
}

/** How many lines the field may grow to, so a short pane keeps its terminal. */
export function maxRows(paneHeight: number): number {
  if (paneHeight < 260) return 2;
  if (paneHeight < 380) return 3;
  return 6;
}

/** Below this width the Send button turns into an icon and the placeholder shortens. */
export const NARROW_PX = 420;
