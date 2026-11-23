// Files panel: worktrees Veal made for agents (plan-21 section 9). Ones in use
// show who has them; kept ones (left with uncommitted work when their agent
// stopped) can be opened in a pane or removed. Remove says what would be lost
// and asks first.
import { useCallback, useEffect, useState } from "react";
import { useLayout } from "../layout/store";
import { basename, tilde } from "../paths";
import { listWorktrees, removeWorktree, type WorktreeInfo } from "../pty";
import { useUi } from "../ui";
import { removalCost } from "../agents/store";

export function AgentWorktrees({ visible }: { visible: boolean }) {
  const [list, setList] = useState<WorktreeInfo[]>([]);
  const [confirm, setConfirm] = useState<WorktreeInfo | null>(null);
  const showToast = useUi((s) => s.showToast);
  const addPane = useLayout((s) => s.addPane);

  const refresh = useCallback(() => {
    listWorktrees().then(setList, (e) => console.warn("worktrees_list", e));
  }, []);
  useEffect(() => {
    if (!visible) return;
    refresh();
    const t = setInterval(refresh, 10_000);
    return () => clearInterval(t);
  }, [visible, refresh]);

  if (list.length === 0) return null;
  const remove = (w: WorktreeInfo) => {
    setConfirm(null);
    removeWorktree(w.path, w.dirty.length > 0).then(
      () => showToast(`Removed ${tilde(w.path)}`),
      (e) => showToast(String(e)),
    ).finally(refresh);
  };
  return (
    <div className="wt-group">
      <h4>Agent worktrees</h4>
      {list.map((w) => (
        <div key={w.path} className="wt-row" title={`${w.path}\nbranch ${w.branch}`}>
          <span className="wt-name">
            {basename(w.path)} · {w.branch}
            {w.key ? ` · ${w.agent} working` : w.dirty.length ? ` · ${w.dirty.length} uncommitted` : ""}
          </span>
          <button className="btn" onClick={() => (addPane(w.path) === null ? showToast("Pane cap reached") : undefined)}>
            Open
          </button>
          {!w.key && (
            <button className="btn" onClick={() => setConfirm(w)}>
              Remove
            </button>
          )}
        </div>
      ))}
      {confirm && (
        <div className="scrim open" onPointerDown={(e) => e.target === e.currentTarget && setConfirm(null)}>
          <div className="modal" role="dialog" aria-modal="true">
            <h3>Remove {basename(confirm.path)}?</h3>
            <div className="field">
              <span>
                The worktree {tilde(confirm.path)} goes. {removalCost(confirm)}
              </span>
              {confirm.dirty.length > 0 && (
                <ul className="dirty-list mono">
                  {confirm.dirty.map((f) => (
                    <li key={f}>{f}</li>
                  ))}
                </ul>
              )}
            </div>
            <div className="row">
              <button type="button" className="btn ghost" onClick={() => setConfirm(null)} autoFocus>
                Cancel
              </button>
              <button type="button" className="btn" onClick={() => remove(confirm)}>
                {confirm.dirty.length ? "Remove and lose changes" : "Remove"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
