// One xterm.js terminal bound to one PTY, with the pane chrome from the
// mockup: status badge, project name, cwd, close, and the compose bar
// (plan-24). Positioned absolutely by PaneLayout so it never remounts when the
// split tree changes shape.
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import { agentPrompt } from "../agents/api";
import { barVisible, shellPasteBytes, SUBMIT_GAP_MS } from "../compose/model";
import { EMPTY, useCompose } from "../compose/store";
import { onDaemonLost, openPty, type PtySession } from "../pty";
import { createResizeScheduler } from "../resize";
import type { PaneNode } from "../layout/tree";
import { basename, tilde } from "../paths";
import { useLayout } from "../layout/store";
import { badgeText, useAgents } from "../agents/store";
import { labelFor } from "../agents/events";
import { pillFor, useAgentStatus } from "../agents/status";
import { useTerminalTitles } from "../agents/titles";
import { panes } from "../layout/tree";
import { projectForCwd, useProjects } from "../projects/store";
import { shellForSpawn, useSettings } from "../settings/store";
import { terminalTheme, useEffectiveMode } from "../theme";
import { IMAGE_PASTE_SEQUENCE, NEWLINE_SEQUENCE, terminalKeyAction, useUi } from "../ui";
import { ComposeBar } from "./ComposeBar";

// Fallback when the container has no layout yet at first fit().
const DEFAULT_COLS = 120;
const DEFAULT_ROWS = 30;

const isWindows = navigator.userAgent.includes("Windows");

interface Props {
  pane: PaneNode;
  /** Detected agent CLI running under this pane's shell (plan-08), or null. */
  agent: string | null;
  focused: boolean;
  style: CSSProperties;
  onFocus(): void;
  onClose(): void;
}

export function TerminalPane({ pane, agent, focused, style, onFocus, onClose }: Props) {
  const { id, cwd, session: sessionKey } = pane;
  // Colour comes from detection alone (plan-17): red and named while an
  // agent runs, blue `shell` otherwise.
  const accent = agent ? "agent" : "shell";
  const hostRef = useRef<HTMLDivElement>(null);
  // Read by the key handler, which is attached once per terminal.
  const agentRef = useRef(agent);
  agentRef.current = agent;
  const termRef = useRef<Terminal | null>(null);
  const [exitCode, setExitCode] = useState<number | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  // The background service stopped (plan-19 5.10). Restart remounts the
  // terminal, and the open spawns afresh: the new daemon has never heard of
  // this key. Not automatic: the agents' work state is gone, and the user
  // should know.
  const [lost, setLost] = useState(false);
  const [generation, setGeneration] = useState(0);
  // Sidebar project name for the header; basename when the pane is elsewhere.
  const projectName = useProjects((s) => projectForCwd(s.projects, cwd)?.name ?? basename(cwd));
  const mode = useEffectiveMode();
  // Started by another agent (plan-21 section 6): who, and at what level.
  const orchestrated = useAgents((s) => s.byKey.get(sessionKey));
  const savedParent = useAgents((s) => s.parentLabels.get(sessionKey));
  const parentKey = orchestrated?.parent ?? null;
  const startedBy = badgeText(orchestrated, savedParent ?? (parentKey ? labelFor(parentKey) : undefined));
  // What the agent is doing (plan-22).
  const status = useAgentStatus((s) => s.byKey.get(sessionKey));
  const pill = pillFor(status, agent, exitCode);

  // The compose bar (plan-24). `opened`: this mount's PTY is attached.
  const [opened, setOpened] = useState(false);
  const [scrolledUp, setScrolledUp] = useState(false);
  const sessionRef = useRef<PtySession | null>(null);
  const barRef = useRef<HTMLTextAreaElement>(null);
  // Ctrl+Shift+E showed the bar: focus it once it has rendered.
  const wantBarFocus = useRef(false);
  const compose = useCompose((s) => s.byKey.get(sessionKey)) ?? EMPTY;
  const composeSetting = useSettings((s) => s.composeBar);
  const live = opened && !lost && !error && exitCode === undefined;
  const showBar = barVisible(agent, compose.override, composeSetting, live);
  const showToast = useUi((s) => s.showToast);

  const toTerminal = () => {
    useCompose.getState().setLastFocus(sessionKey, "term");
    termRef.current?.focus();
  };
  // Ctrl+Shift+E in the terminal: show the bar if it's hidden, and go to it.
  // Read by the key handler, which is attached once per terminal.
  const toBarRef = useRef(() => {});
  toBarRef.current = () => {
    if (!live) return;
    const c = useCompose.getState();
    if (!showBar) c.setOverride(sessionKey, "shown");
    c.setLastFocus(sessionKey, "bar");
    if (barRef.current) barRef.current.focus();
    else wantBarFocus.current = true;
  };
  useEffect(() => {
    if (wantBarFocus.current && barRef.current) {
      wantBarFocus.current = false;
      barRef.current.focus();
    }
  });

  // An agent's text goes through the daemon (bracketed paste or the kind's
  // soft newline, then CR after its submit gap); a shell's is written here.
  // Neither is xterm user input, so the view stays where the user scrolled.
  const send = async (text: string) => {
    try {
      if (agent) {
        await agentPrompt(sessionKey, text);
      } else {
        const session = sessionRef.current;
        const term = termRef.current;
        if (!session || !term) throw new Error("the shell is not running");
        await session.write(shellPasteBytes(text, term.modes.bracketedPasteMode));
        await new Promise((r) => setTimeout(r, SUBMIT_GAP_MS));
        await session.write("\r");
      }
      // Typed on while it was sending: keep what's there now.
      const c = useCompose.getState();
      if ((c.byKey.get(sessionKey)?.draft ?? "") === text) c.setDraft(sessionKey, "");
    } catch (e) {
      showToast(`Not sent: ${e instanceof Error ? e.message : String(e)}`);
    }
  };

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      fontSize: 13,
      fontFamily: '"Geist Mono", "Cascadia Mono", Consolas, monospace',
      scrollback: 5000,
      cursorBlink: true,
      allowProposedApi: true,
      theme: terminalTheme(),
      // Turns on xterm's ConPTY heuristics. At this build it reflows the main
      // screen on resize and leaves only the alternate screen alone.
      windowsPty: isWindows ? { backend: "conpty", buildNumber: 26200 } : undefined,
    });
    termRef.current = term;
    // Let Ctrl+1/2/3 reach the window listener (view switching) instead of
    // the shell, Ctrl+C over a selection copy it rather than send ^C
    // (plan-16), Ctrl+V paste rather than send ^V, and Shift/Ctrl+Enter send
    // Alt+Enter's bytes (a new line in agent CLIs) while an agent is detected;
    // a plain shell has no binding for Alt+Enter, so there they stay a CR.
    // Returning false keeps the key from xterm entirely.
    term.attachCustomKeyEventHandler((e) => {
      switch (terminalKeyAction(e, term.hasSelection())) {
        case "view":
          return false;
        case "copy":
          // xterm asks on keydown, keypress and keyup; copy once.
          if (e.type === "keydown") {
            navigator.clipboard.writeText(term.getSelection()).catch((err) => console.warn("clipboard", err));
            term.clearSelection();
            e.preventDefault();
          }
          return false;
        case "paste":
          // Keep it from xterm but let the browser's default paste run: the
          // textarea's `paste` event is xterm's paste path (bracketed paste).
          return false;
        case "compose":
          // The bar is switched off in Settings: the key is ^E for the shell.
          if (!useSettings.getState().composeBar) return true;
          if (e.type === "keydown") {
            toBarRef.current();
            e.preventDefault();
          }
          return false;
        case "newline":
          if (!agentRef.current) return true;
          if (e.type === "keydown") {
            term.input(NEWLINE_SEQUENCE);
            e.preventDefault();
          }
          return false;
        default:
          return true;
      }
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    // The default Unicode 6 table makes an emoji 1 column wide where the shell's
    // emulator says 2, and a restored screen must agree with it (plan-19).
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = "11";
    term.open(host);

    // Plan-24: the bar's ↓ shows while the view is above the bottom, and the
    // pane returns focus to whichever of terminal and bar had it last.
    const updateScrolled = () => {
      const b = term.buffer.active;
      setScrolledUp(b.viewportY < b.baseY);
    };
    const onTermFocus = () => useCompose.getState().setLastFocus(sessionKey, "term");
    term.textarea?.addEventListener("focus", onTermFocus);

    // A paste with an image and no text would paste nothing; send Alt+V's
    // bytes instead so an agent CLI reads the image off the clipboard.
    // Capture phase, ahead of xterm's own listener on its textarea.
    const onPaste = (e: ClipboardEvent) => {
      const data = e.clipboardData;
      if (!data || data.getData("text/plain")) return;
      if (![...data.items].some((item) => item.type.startsWith("image/"))) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      term.input(IMAGE_PASTE_SEQUENCE);
    };
    host.addEventListener("paste", onPaste, true);

    // GPU renderer; fall back to the DOM renderer if the context is lost.
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => webgl.dispose());
      term.loadAddon(webgl);
    } catch (e) {
      console.warn("WebGL renderer unavailable, using DOM renderer", e);
    }

    fit.fit();
    const cols = term.cols || DEFAULT_COLS;
    const rows = term.rows || DEFAULT_ROWS;

    let session: PtySession | null = null;
    let disposed = false;
    const offLost = onDaemonLost(() => {
      if (disposed) return;
      session = null;
      sessionRef.current = null;
      setLost(true);
    });
    const disposables: Array<() => void> = [
      () => host.removeEventListener("paste", onPaste, true),
      () => term.textarea?.removeEventListener("focus", onTermFocus),
      term.onScroll(updateScrolled).dispose,
      term.onWriteParsed(updateScrolled).dispose,
      // What the agent is working on, for the sidebar's agents list.
      term.onTitleChange((t) => useTerminalTitles.getState().set(sessionKey, t)).dispose,
      () => useTerminalTitles.getState().forget(sessionKey),
    ];

    // Wire input before spawning. ConPTY's conhost opens with a cursor-position
    // query (ESC [ 6 n) and stalls all output until the terminal answers it;
    // when several panes spawn at once (layout restore) that query can reach
    // xterm before pty_spawn resolves, so replies are queued until it does.
    const pendingInput: string[] = [];
    disposables.push(
      term.onData((d) => {
        if (session) session.write(d).catch((e) => console.warn("pty_write", e));
        else pendingInput.push(d);
      }).dispose,
    );

    // Dev-only hook so panes can be driven and inspected over CDP.
    if (import.meta.env.DEV) {
      const w = window as unknown as { __veal?: { panes: Map<number, unknown> } };
      w.__veal ??= { panes: new Map() };
      w.__veal.panes.set(id, {
        term,
        get session() {
          return session;
        },
      });
      disposables.push(() => w.__veal?.panes.delete(id));
    }

    const resizer = createResizeScheduler(({ cols, rows }) => {
      session?.resize(cols, rows).catch((e) => console.warn("pty_resize", e));
    });
    const observer = new ResizeObserver(() => {
      if (disposed) return;
      fit.fit();
      resizer.schedule({ cols: term.cols, rows: term.rows });
    });
    observer.observe(host);

    // The shell and proxy settings are read at spawn time: they apply to new panes only.
    const settings = useSettings.getState();
    const shell = shellForSpawn(settings.shell);
    const { proxyMode, proxyPort, proxyBypass } = settings;
    // A spawn is the one thing that notices a pinned root going away or
    // coming back (plan-16); the sidebar shows it.
    const markRoot = (missing: boolean) => {
      const { projects, markMissing } = useProjects.getState();
      const project = projectForCwd(projects, cwd);
      if (project) markMissing(project.id, missing);
    };
    // xterm's write callback fires once the bytes are parsed; the next
    // fetch waits for it (plan-15).
    // Attaches if this pane's shell is already running (a reload), and then the
    // first bytes are a snapshot of its screen. Otherwise this starts the shell.
    openPty({ key: sessionKey, cwd, cols, rows, shell, proxyMode, proxyPort, proxyBypass }, (bytes, done) =>
      term.write(bytes, done),
    )
      .then((s) => {
        if (disposed) {
          s.detach().catch(() => {});
          return;
        }
        session = s;
        sessionRef.current = s;
        setOpened(true);
        markRoot(false);
        for (const d of pendingInput.splice(0)) s.write(d).catch((e) => console.warn("pty_write", e));
        // The pane may have been resized while spawn was in flight.
        if (term.cols !== cols || term.rows !== rows) {
          resizer.schedule({ cols: term.cols, rows: term.rows });
        }
        disposables.push(
          s.onExit((code) => {
            // A clean `exit` closes the pane; anything else stays visible.
            // Straight to the store: the shell is gone, so the agent close
            // guard on `onClose` (plan-16) must not ask.
            if (code === 0) useLayout.getState().closePane(id);
            else setExitCode(code);
          }),
          // Detection is keyed by PTY id in Rust; the layout keys by pane id.
          s.onAgent((agent) => useLayout.getState().setAgent(id, agent)),
        );
      })
      .catch((e) => {
        setError(String(e));
        if (String(e).startsWith("no such directory")) markRoot(true);
      });

    return () => {
      disposed = true;
      offLost();
      observer.disconnect();
      resizer.cancel();
      disposables.forEach((d) => d());
      // Only detaches: the shell ends when the pane leaves the layout (sessions.ts).
      session?.detach().catch(() => {});
      sessionRef.current = null;
      setOpened(false);
      setScrolledUp(false);
      term.dispose();
      termRef.current = null;
    };
  }, [id, cwd, sessionKey, generation]);

  // Plan-11: xterm's palette follows the app's tokens. Declared after the
  // mount effect so the first run sees the terminal; re-runs on mode change.
  useEffect(() => {
    const term = termRef.current;
    if (term) term.options.theme = terminalTheme();
  }, [mode]);

  // Focusing the pane returns to where its input was last (plan-24).
  useEffect(() => {
    if (!focused) return;
    const where = useCompose.getState().byKey.get(sessionKey)?.lastFocus;
    if (where === "bar" && barRef.current) barRef.current.focus();
    else termRef.current?.focus();
  }, [focused, sessionKey]);

  // The bar went away (hidden, or the agent ended) while it had the input.
  useEffect(() => {
    if (showBar) return;
    const c = useCompose.getState();
    if (c.byKey.get(sessionKey)?.lastFocus !== "bar") return;
    c.setLastFocus(sessionKey, "term");
    if (focused) termRef.current?.focus();
  }, [showBar, focused, sessionKey]);

  // The pane closed: its draft goes with it.
  useEffect(() => () => useCompose.getState().drop(sessionKey), [sessionKey]);

  return (
    <div
      className={`pane ${accent}${focused ? " focused" : ""}`}
      style={style}
      data-pane={id}
      onPointerDown={onFocus}
    >
      <div className="pane-head">
        <span className={`badge ${accent}`} title={agent ? `${agent} running` : undefined}>
          {agent ?? "shell"}
        </span>
        {pill && (
          <span className={`agent-status ${pill.status}`} title={pill.title}>
            {pill.label}
          </span>
        )}
        {startedBy && (
          <button
            className="badge started"
            title={
              parentKey
                ? `Focus the pane that started this one · ${orchestrated?.state ?? ""}`
                : `Its parent has ended; only you can prompt or stop it · ${orchestrated?.state ?? ""}`
            }
            disabled={!parentKey}
            onClick={(e) => {
              e.stopPropagation();
              const { tree, focus } = useLayout.getState();
              const parent = panes(tree).find((p) => p.session === parentKey);
              if (parent) focus(parent.id);
            }}
          >
            {startedBy}
          </button>
        )}
        <span className="pname">{projectName}</span>
        <span className="cwd" title={cwd}>{tilde(cwd)}</span>
        <button
          className="close"
          title="Close pane"
          onClick={(e) => {
            e.stopPropagation();
            onClose();
          }}
        >
          ×
        </button>
      </div>
      <div className="pane-term" ref={hostRef} onPointerDown={() => useCompose.getState().setLastFocus(sessionKey, "term")} />
      {showBar && (
        <ComposeBar
          name={agent ?? "shell"}
          draft={compose.draft}
          status={agent ? status : undefined}
          scrolledUp={scrolledUp}
          textareaRef={barRef}
          onDraft={(text) => useCompose.getState().setDraft(sessionKey, text)}
          onSend={send}
          onToTerminal={toTerminal}
          onPage={(dir) => termRef.current?.scrollPages(dir)}
          onBottom={() => termRef.current?.scrollToBottom()}
          onHide={() => {
            useCompose.getState().setOverride(sessionKey, "hidden");
            toTerminal();
          }}
          onFocusBar={() => useCompose.getState().setLastFocus(sessionKey, "bar")}
        />
      )}
      {lost ? (
        <div className="pane-footer error">
          background service stopped{" "}
          <button
            className="btn"
            onClick={(e) => {
              e.stopPropagation();
              setLost(false);
              setError(null);
              setExitCode(undefined);
              setGeneration((g) => g + 1);
            }}
          >
            Restart
          </button>
        </div>
      ) : (
        error && <div className="pane-footer error">failed to start shell: {error}</div>
      )}
      {!lost && exitCode !== undefined && (
        <div className="pane-footer">process exited (code {exitCode ?? "?"})</div>
      )}
    </div>
  );
}
