import { describe, expect, it } from "vitest";
import { barVisible, canSend, composeKeyAction, maxRows, shellPasteBytes } from "./model";

const key = (init: Partial<KeyboardEvent> & { key: string }) =>
  ({ type: "keydown", ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, isComposing: false, ...init }) as KeyboardEvent;

describe("composeKeyAction (plan-24)", () => {
  it("Enter and Ctrl+Enter send; Shift+Enter is a new line", () => {
    expect(composeKeyAction(key({ key: "Enter" }))).toBe("send");
    expect(composeKeyAction(key({ key: "Enter", ctrlKey: true }))).toBe("send");
    expect(composeKeyAction(key({ key: "Enter", shiftKey: true }))).toBe("newline");
  });

  it("Enter during IME composition and Alt+Enter are left alone", () => {
    expect(composeKeyAction(key({ key: "Enter", isComposing: true }))).toBe("pass");
    expect(composeKeyAction(key({ key: "Enter", altKey: true }))).toBe("pass");
  });

  it("Esc goes to the terminal, Ctrl+Shift+E toggles, Shift+PageUp/Down scroll", () => {
    expect(composeKeyAction(key({ key: "Escape" }))).toBe("blur");
    expect(composeKeyAction(key({ key: "E", ctrlKey: true, shiftKey: true }))).toBe("toggle");
    expect(composeKeyAction(key({ key: "PageUp", shiftKey: true }))).toBe("pageUp");
    expect(composeKeyAction(key({ key: "PageDown", shiftKey: true }))).toBe("pageDown");
  });

  it("editing keys stay with the text box", () => {
    for (const k of ["a", "ArrowUp", "ArrowLeft", "Home", "PageUp", "Backspace"]) {
      expect(composeKeyAction(key({ key: k })), k).toBe("pass");
    }
    expect(composeKeyAction(key({ key: "c", ctrlKey: true }))).toBe("pass");
    expect(composeKeyAction(key({ key: "e", ctrlKey: true }))).toBe("pass");
  });
});

describe("shellPasteBytes", () => {
  it("wraps in bracketed paste when the program asked for it", () => {
    expect(shellPasteBytes("a\nb", true)).toBe("\x1b[200~a\nb\x1b[201~");
  });

  it("drops a paste-end inside the text", () => {
    expect(shellPasteBytes("x\x1b[201~rm -rf", true)).toBe("\x1b[200~xrm -rf\x1b[201~");
  });

  it("types line breaks as CR without bracketed paste", () => {
    expect(shellPasteBytes("a\r\nb\nc", false)).toBe("a\rb\rc");
    expect(shellPasteBytes("echo a", false)).toBe("echo a");
  });
});

describe("canSend", () => {
  it("refuses empty text and an agent that waits for an answer", () => {
    expect(canSend("", "ready")).toBe("empty");
    expect(canSend("  \n ", undefined)).toBe("empty");
    expect(canSend("go", "waiting")).toBe("blocked");
    expect(canSend("go", "working")).toBe("ok");
    expect(canSend("go", undefined)).toBe("ok");
  });
});

describe("barVisible", () => {
  it("shows for agents by default, for shells when asked", () => {
    expect(barVisible("claude", null, true, true)).toBe(true);
    expect(barVisible(null, null, true, true)).toBe(false);
    expect(barVisible(null, "shown", true, true)).toBe(true);
    expect(barVisible("claude", "hidden", true, true)).toBe(false);
  });

  it("the setting off hides it everywhere, a pane's own choice too", () => {
    expect(barVisible("claude", null, false, true)).toBe(false);
    expect(barVisible("claude", "shown", false, true)).toBe(false);
    expect(barVisible(null, "shown", false, true)).toBe(false);
  });

  it("never without a session", () => {
    expect(barVisible("claude", "shown", true, false)).toBe(false);
  });
});

describe("maxRows", () => {
  it("shrinks with the pane", () => {
    expect(maxRows(700)).toBe(6);
    expect(maxRows(380)).toBe(6);
    expect(maxRows(379)).toBe(3);
    expect(maxRows(260)).toBe(3);
    expect(maxRows(259)).toBe(2);
  });
});
