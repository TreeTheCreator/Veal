// Review comments, per target folder (plan-23). Runtime only: a review in
// progress is sent within minutes, and line numbers go stale anyway.
import { create } from "zustand";
import { normalizePath } from "../paths";
import type { Comment } from "./model";

/** One key per folder however its path is spelled. */
export const rootKey = (root: string) => normalizePath(root).replace(/\//g, "\\").toLowerCase();

interface ReviewState {
  /** Comments by `rootKey`. */
  comments: Map<string, Comment[]>;
  /** The folder picked in the toolbar; null follows the active project. */
  picked: string | null;
  pick(root: string | null): void;
  add(root: string, c: Omit<Comment, "id">): void;
  remove(root: string, id: string): void;
  clear(root: string): void;
}

let seq = 0;

export const useReview = create<ReviewState>((set, get) => ({
  comments: new Map(),
  picked: null,
  pick(picked) {
    set({ picked });
  },
  add(root, c) {
    const k = rootKey(root);
    const list = [...(get().comments.get(k) ?? []), { ...c, id: `c${++seq}` }];
    set({ comments: new Map(get().comments).set(k, list) });
  },
  remove(root, id) {
    const k = rootKey(root);
    const list = (get().comments.get(k) ?? []).filter((c) => c.id !== id);
    set({ comments: new Map(get().comments).set(k, list) });
  },
  clear(root) {
    const comments = new Map(get().comments);
    comments.delete(rootKey(root));
    set({ comments });
  },
}));

const NONE: Comment[] = [];
export const selectComments = (root: string | null) => (s: ReviewState) =>
  (root ? s.comments.get(rootKey(root)) : undefined) ?? NONE;
