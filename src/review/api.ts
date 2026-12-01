// Thin wrapper over the Review commands (src-tauri/src/review.rs, plan-23),
// mirroring fs.ts.
import { invoke } from "@tauri-apps/api/core";

/** One changed file, against the base. */
export interface Changed {
  /** Relative to the root, `/`-separated. */
  path: string;
  /** `M`, `A`, `D`, `T`, or `?` for untracked. */
  status: string;
  /** Null for a binary file. */
  added: number | null;
  removed: number | null;
}

export interface Status {
  base: string;
  files: Changed[];
}

export interface FileDiff {
  /** Null: not in the base. */
  original: string | null;
  /** Null: not on disk. */
  current: string | null;
  binary: boolean;
  tooLarge: boolean;
}

export const review = {
  status: (root: string, repo: string | null) => invoke<Status>("review_status", { root, repo }),
  file: (root: string, base: string, path: string) => invoke<FileDiff>("review_file", { root, base, path }),
  discard: (root: string, base: string, path: string) => invoke<void>("review_discard", { root, base, path }),
  /** Resolves to the new commit's short hash. */
  commit: (root: string, message: string) => invoke<string>("review_commit", { root, message }),
  /** Types `text` into the agent in session `key` and submits it (the daemon's `agent_prompt`). */
  prompt: (key: string, text: string) => invoke<void>("agent_prompt", { key, text }),
};
