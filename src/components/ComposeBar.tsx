// The compose bar (plan-24): a text box pinned under a terminal pane, so the
// user can read any point of the scrollback while typing the next prompt.
// The pane owns sending, scrolling and focus; this is the box and its keys.
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import type { Status } from "../agents/status";
import { canSend, composeKeyAction, maxRows, NARROW_PX } from "../compose/model";
import { Icon } from "../Icon";

interface Props {
  /** The agent's name, or "shell". */
  name: string;
  draft: string;
  status: Status | undefined;
  scrolledUp: boolean;
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  onDraft(text: string): void;
  /** Resolves once the text is written; rejects with the reason it wasn't. */
  onSend(text: string): Promise<void>;
  onToTerminal(): void;
  onPage(dir: -1 | 1): void;
  onBottom(): void;
  onHide(): void;
  /** The textarea got focus, or is about to (pointer-down). */
  onFocusBar(): void;
}

export function ComposeBar(p: Props) {
  const rootRef = useRef<HTMLDivElement>(null);
  const [narrow, setNarrow] = useState(false);
  const [rows, setRows] = useState(6);
  const [blocked, setBlocked] = useState(false);
  const [pending, setPending] = useState(false);

  // Narrow by the bar's own width; the row cap by the pane's height.
  useEffect(() => {
    const root = rootRef.current;
    const pane = root?.parentElement;
    if (!root || !pane) return;
    const observer = new ResizeObserver(() => {
      setNarrow(root.clientWidth < NARROW_PX);
      setRows(maxRows(pane.clientHeight));
    });
    observer.observe(root);
    observer.observe(pane);
    return () => observer.disconnect();
  }, []);

  // Grow with the text, wrapped lines included, up to the cap; then scroll.
  useLayoutEffect(() => {
    const ta = p.textareaRef.current;
    if (!ta) return;
    const css = getComputedStyle(ta);
    const line = parseFloat(css.lineHeight) || 18;
    const chrome = parseFloat(css.paddingTop) + parseFloat(css.paddingBottom) + parseFloat(css.borderTopWidth) + parseFloat(css.borderBottomWidth);
    ta.style.height = "auto";
    ta.style.height = `${Math.min(ta.scrollHeight + parseFloat(css.borderTopWidth) + parseFloat(css.borderBottomWidth), line * rows + chrome)}px`;
  }, [p.draft, rows, narrow, p.textareaRef]);

  // The hint is about the Enter just pressed: gone once the text or the state moves on.
  useEffect(() => setBlocked(false), [p.draft, p.status]);

  const send = () => {
    if (pending) return;
    const check = canSend(p.draft, p.status);
    if (check === "blocked") return setBlocked(true);
    if (check === "empty") return;
    setPending(true);
    p.onSend(p.draft).finally(() => setPending(false));
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    switch (composeKeyAction(e.nativeEvent)) {
      case "send":
        e.preventDefault();
        send();
        break;
      case "blur":
        e.preventDefault();
        p.onToTerminal();
        break;
      case "toggle":
        e.preventDefault();
        p.onToTerminal();
        break;
      case "pageUp":
        e.preventDefault();
        p.onPage(-1);
        break;
      case "pageDown":
        e.preventDefault();
        p.onPage(1);
        break;
      default:
        // Shift+Enter and editing keys: the text box's own behaviour.
        break;
    }
  };

  const empty = !p.draft.trim();
  return (
    <div className="pane-compose" ref={rootRef} onPointerDown={p.onFocusBar}>
      {blocked && <div className="compose-hint">Answer the prompt in the terminal first — Ctrl+Shift+E</div>}
      <div className="compose-row">
        <textarea
          ref={p.textareaRef}
          rows={1}
          value={p.draft}
          spellCheck={false}
          aria-label={`Message ${p.name}`}
          placeholder={narrow ? `Message ${p.name}` : `Message ${p.name} — Enter to send, Shift+Enter for a new line`}
          onChange={(e) => p.onDraft(e.target.value)}
          onKeyDown={onKeyDown}
          onFocus={p.onFocusBar}
        />
        {p.scrolledUp && (
          <button className="compose-icon" title="Jump to the bottom" aria-label="Jump to the bottom" onClick={p.onBottom}>
            <Icon name="down" />
          </button>
        )}
        <button
          className={`btn compose-send${narrow ? " narrow" : ""}`}
          title="Send (Enter)"
          aria-label="Send"
          disabled={empty || pending}
          onClick={send}
        >
          {narrow ? <Icon name="up" size={15} /> : "Send"}
        </button>
        <button className="compose-icon close" title="Hide (Ctrl+Shift+E brings it back)" aria-label="Hide the compose bar" onClick={p.onHide}>
          ×
        </button>
      </div>
    </div>
  );
}
