// Review view (plan-23): the git changes of the active project, or of one of
// its agents' worktrees, against the base. Changed files with +/- on the
// left, a diff of the picked one on the right. Click a line to comment;
// Send gathers every comment into one prompt for the agent working there.
// Per-file Discard and a stage-all-and-commit box cover the small fixes.
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Batch } from "../files/store";
import { useLayout } from "../layout/store";
import { samePath, tilde } from "../paths";
import { selectActive, useProjects } from "../projects/store";
import { listWorktrees, type WorktreeInfo } from "../pty";
import { review, type Changed, type FileDiff, type Status } from "../review/api";
import { buildPrompt, commentsFor, ownerFor, targetsFor, totals } from "../review/model";
import { selectComments, useReview } from "../review/store";
import { useUi } from "../ui";
import { DiffViewer } from "./DiffViewer";

/** Worktrees are outside every watched root, so they are polled while shown. */
const POLL_MS = 4000;
/** A watcher burst is followed by a status this long after it settles. */
const SETTLE_MS = 300;

const STATUS_LABEL: Record<string, string> = { M: "modified", A: "added", D: "deleted", T: "type changed", "?": "new" };

export function ReviewView({ visible }: { visible: boolean }) {
  const active = useProjects(selectActive);
  const loaded = useProjects((s) => s.loaded);
  const showToast = useUi((s) => s.showToast);
  const tree = useLayout((s) => s.tree);
  const agents = useLayout((s) => s.agents);
  const focused = useLayout((s) => s.focused);
  const picked = useReview((s) => s.picked);
  const pick = useReview((s) => s.pick);

  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const targets = useMemo(() => targetsFor(active, worktrees), [active, worktrees]);
  const target = targets.find((t) => picked && samePath(t.root, picked)) ?? targets[0] ?? null;
  const root = target?.root ?? null;
  const comments = useReview(selectComments(root));
  const owner = ownerFor(target, tree, agents, focused);

  const [status, setStatus] = useState<Status | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const [draft, setDraft] = useState<{ line: number; code: string } | null>(null);
  const [message, setMessage] = useState("");
  const [confirm, setConfirm] = useState<Changed | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!visible) return;
    const load = () => listWorktrees().then(setWorktrees, (e) => console.warn("worktrees_list", e));
    load();
    const t = setInterval(load, 10_000);
    return () => clearInterval(t);
  }, [visible]);

  // Replies for a folder no longer shown are dropped.
  const gen = useRef(0);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;

  const refresh = useCallback(() => {
    if (!target) return;
    const mine = ++gen.current;
    review.status(target.root, target.repo).then(
      (s) => {
        if (mine !== gen.current) return;
        setStatus(s);
        setError(null);
        const keep = s.files.find((f) => f.path === selectedRef.current);
        const path = keep?.path ?? s.files[0]?.path ?? null;
        setSelected(path);
        if (!path) return setDiff(null);
        review.file(target.root, s.base, path).then(
          (d) => mine === gen.current && setDiff(d),
          (e) => mine === gen.current && setError(String(e)),
        );
      },
      (e) => {
        if (mine !== gen.current) return;
        setStatus(null);
        setDiff(null);
        setError(String(e));
      },
    );
  }, [target?.root, target?.repo]); // eslint-disable-line react-hooks/exhaustive-deps

  // A new folder starts clean.
  useEffect(() => {
    setStatus(null);
    setSelected(null);
    setDiff(null);
    setDraft(null);
    setError(null);
  }, [root]);

  useEffect(() => {
    if (visible) refresh();
  }, [visible, refresh]);

  // Project: the watcher says when files change. Worktree: poll.
  useEffect(() => {
    if (!visible || !target || !active) return;
    if (target.repo) {
      const t = setInterval(refresh, POLL_MS);
      return () => clearInterval(t);
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const un = listen<Batch>("fs-changed", ({ payload }) => {
      if (payload.projectId !== active.id) return;
      clearTimeout(timer);
      timer = setTimeout(refresh, SETTLE_MS);
    });
    return () => {
      clearTimeout(timer);
      void un.then((f) => f());
    };
  }, [visible, target?.root, target?.repo, active?.id, refresh]); // eslint-disable-line react-hooks/exhaustive-deps

  const open = (path: string) => {
    if (!target || !status || path === selected) return;
    setSelected(path);
    setDraft(null);
    setDiff(null);
    const mine = gen.current;
    review.file(target.root, status.base, path).then(
      (d) => mine === gen.current && selectedRef.current === path && setDiff(d),
      (e) => showToast(String(e)),
    );
  };

  const send = () => {
    if (!owner || !root || comments.length === 0) return;
    setBusy(true);
    const n = comments.length;
    review
      .prompt(owner.key, buildPrompt(comments))
      .then(
        () => {
          useReview.getState().clear(root);
          showToast(`Sent ${n} comment${n === 1 ? "" : "s"} to ${owner.label}`);
        },
        (e) => showToast(`Not sent: ${e}`),
      )
      .finally(() => setBusy(false));
  };

  const discard = (f: Changed) => {
    setConfirm(null);
    if (!target || !status) return;
    review.discard(target.root, status.base, f.path).then(
      () => showToast(`Discarded ${f.path}`),
      (e) => showToast(String(e)),
    ).finally(refresh);
  };

  const commit = () => {
    if (!target || !message.trim()) return;
    setBusy(true);
    review
      .commit(target.root, message)
      .then(
        (hash) => {
          setMessage("");
          showToast(`Committed ${hash}`);
        },
        (e) => showToast(`Commit failed: ${e}`),
      )
      .finally(() => {
        setBusy(false);
        refresh();
      });
  };

  if (!active || !target) {
    return <div className="empty">{loaded ? "Pin a project to review its changes." : ""}</div>;
  }

  const files = status?.files ?? [];
  const sum = totals(files);
  const current = files.find((f) => f.path === selected) ?? null;
  const sendHint = !owner
    ? "No agent is running in this folder"
    : comments.length === 0
      ? "Click a line to comment"
      : `Types the comments into ${owner.label}'s pane`;

  return (
    <>
      <div className="toolbar">
        <span>Review</span>
        {targets.length > 1 ? (
          <select className="rv-target" value={target.root} onChange={(e) => pick(e.target.value)} title={target.root}>
            {targets.map((t) => (
              <option key={t.root} value={t.root}>
                {t.label}
              </option>
            ))}
          </select>
        ) : (
          <span className="mono" style={{ color: "var(--text)" }}>{tilde(target.root)}</span>
        )}
        {status && (
          <span className="hint mono" title={`Compared with ${status.base}`}>
            vs {status.base.slice(0, 7)} · <span className="rv-add">+{sum.added}</span> <span className="rv-del">−{sum.removed}</span>
          </span>
        )}
        <button className="btn" onClick={refresh}>Refresh</button>
        <span className="grow" />
        <span className="hint">{sendHint}</span>
        <button className="btn primary" onClick={send} disabled={!owner || comments.length === 0 || busy}>
          Send to agent{comments.length ? ` (${comments.length})` : ""}
        </button>
      </div>
      <div className="files review">
        <div className="files-left">
          <div className="rv-files">
            {error && !status && <div className="tree-error">{error}</div>}
            {status && files.length === 0 && <div className="hint rv-none">No changes against {status.base.slice(0, 7)}.</div>}
            {files.map((f) => {
              const n = commentsFor(comments, f.path).length;
              return (
                <button
                  key={f.path}
                  className={`node rv-file${f.path === selected ? " open-file" : ""}`}
                  onClick={() => open(f.path)}
                  title={`${f.path} · ${STATUS_LABEL[f.status] ?? f.status}`}
                >
                  <span className={`rv-st rv-st-${f.status === "?" ? "U" : f.status}`}>{f.status === "?" ? "U" : f.status}</span>
                  <span className="nname">{f.path}</span>
                  {n > 0 && <span className="chip">{n}</span>}
                  <span className="rv-counts">
                    {f.added === null ? (
                      "bin"
                    ) : (
                      <>
                        <span className="rv-add">+{f.added}</span> <span className="rv-del">−{f.removed}</span>
                      </>
                    )}
                  </span>
                </button>
              );
            })}
          </div>
          <div className="rv-commit">
            <textarea
              rows={2}
              placeholder="Commit message"
              value={message}
              onChange={(e) => setMessage(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && e.ctrlKey) {
                  e.preventDefault();
                  commit();
                }
              }}
            />
            <button className="btn" onClick={commit} disabled={!message.trim() || files.length === 0 || busy}>
              Stage all and commit
            </button>
          </div>
        </div>
        <div className="viewer">
          {current ? (
            <div className="viewer-head">
              <span className="viewer-path"><b>{current.path}</b></span>
              <span className="grow" />
              <span className="pill">{STATUS_LABEL[current.status] ?? current.status}</span>
              <button className="btn ghost" onClick={() => setConfirm(current)}>Discard</button>
            </div>
          ) : (
            <div className="viewer-head hint">{files.length ? "No file picked" : "Nothing to review"}</div>
          )}
          {current && diff && !diff.binary && !diff.tooLarge ? (
            <DiffViewer
              name={current.path}
              original={diff.original ?? ""}
              current={diff.current ?? ""}
              comments={commentsFor(comments, current.path)}
              draft={draft?.line ?? null}
              onLine={(line, code) => diff.current !== null && setDraft({ line, code })}
              onSave={(text) => {
                if (!draft || !root) return;
                useReview.getState().add(root, { path: current.path, line: draft.line, code: draft.code, text });
                setDraft(null);
              }}
              onCancel={() => setDraft(null)}
              onRemove={(id) => root && useReview.getState().remove(root, id)}
            />
          ) : (
            <div className="viewer-empty">
              {diff?.binary ? "Binary file — not shown" : diff?.tooLarge ? "Over 1 MB — not shown" : current ? "" : "Changes show here."}
            </div>
          )}
        </div>
      </div>

      {confirm && (
        <div className="scrim open" onPointerDown={(e) => e.target === e.currentTarget && setConfirm(null)}>
          <div className="modal" role="dialog" aria-modal="true">
            <h3>Discard changes to {confirm.path}?</h3>
            <div className="field">
              <span>
                {confirm.status === "A" || confirm.status === "?"
                  ? "The file is new since the base, so it goes to the Recycle Bin."
                  : `The file goes back to how it is at ${status?.base.slice(0, 7)}. Its changes are lost.`}
              </span>
            </div>
            <div className="row">
              <button type="button" className="btn ghost" onClick={() => setConfirm(null)} autoFocus>
                Cancel
              </button>
              <button type="button" className="btn" onClick={() => discard(confirm)}>
                Discard
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
