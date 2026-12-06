// Thin wrapper over the filesystem commands (src-tauri/src/fs.rs), mirroring
// db.ts. All are confined to pinned project roots on the Rust side.
import { invoke } from "@tauri-apps/api/core";

export type EntryKind = "dir" | "file";

export interface Entry {
  name: string;
  kind: EntryKind;
  size: number;
}

export interface FileText {
  text: string;
  size: number;
  /** Modification time, ms since the epoch; a save must present it back. */
  mtime: number;
  /** A UTF-8 BOM was stripped; the save restores it. */
  bom: boolean;
  /** The bytes were not UTF-8 and `text` holds U+FFFD replacements (plan-16): read-only. */
  lossy: boolean;
}

/** Size and mtime only; the watcher's re-read of an open image compares these first (plan-25). */
export interface Stat {
  size: number;
  mtime: number;
}

export interface Written {
  size: number;
  mtime: number;
}

export interface WriteOptions {
  crlf: boolean;
  bom: boolean;
  /** `null` skips the conflict check (Overwrite). */
  expectedMtime: number | null;
}

export const fs = {
  list: (dir: string) => invoke<Entry[]>("fs_list", { dir }),
  read: (path: string) => invoke<FileText>("fs_read", { path }),
  /** An image's raw bytes (plan-25); errors `too large: N bytes`, `too many pixels: W x H`. */
  readImage: (path: string) => invoke<ArrayBuffer>("fs_read_image", { path }),
  stat: (path: string) => invoke<Stat>("fs_stat", { path }),
  write: (path: string, text: string, o: WriteOptions) =>
    invoke<Written>("fs_write", { path, text, crlf: o.crlf, bom: o.bom, expectedMtime: o.expectedMtime }),
  /** Resolves to the new entry's path. */
  create: (dir: string, name: string, kind: EntryKind) => invoke<string>("fs_create", { dir, name, kind }),
  /** Resolves to the renamed entry's path. */
  rename: (path: string, name: string) => invoke<string>("fs_rename", { path, name }),
  /** To the Recycle Bin. */
  delete: (path: string) => invoke<void>("fs_delete", { path }),
};
