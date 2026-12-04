// Images in the Files view (plan-25): which files are images, and the zoom
// arithmetic of the viewer, kept out of the component. Pure; vitest-tested.

/** Mirrors `image_mime` in src-tauri/src/fs.rs: by extension, case-insensitive. */
const MIMES: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  ico: "image/x-icon",
  svg: "image/svg+xml",
};

/** The mime type a path or name is shown as, or null when it is not an image. `.png` alone is not one. */
export function imageMime(path: string): string | null {
  const name = path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return null;
  return MIMES[name.slice(dot + 1).toLowerCase()] ?? null;
}

/** The extension as written, for messages ("not really a .webp"). */
export function extensionOf(path: string): string {
  const name = path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot) : "";
}

export interface Size {
  w: number;
  h: number;
}

/** Space kept around the image inside the stage, each side. */
export const PAD = 16;

export const ZOOMS = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1, 1.5, 2, 3, 4, 6, 8, 12, 16, 24, 32];
export const MIN_ZOOM = ZOOMS[0];
export const MAX_ZOOM = ZOOMS[ZOOMS.length - 1];

/** Shrinks to fit the stage (less `PAD` each side), never enlarges. */
export function fitScale(nat: Size, stage: Size, pad = PAD): number {
  if (nat.w <= 0 || nat.h <= 0) return 1;
  const s = Math.min(1, (stage.w - 2 * pad) / nat.w, (stage.h - 2 * pad) / nat.h);
  // A stage narrower than the padding (mid-layout) must not give a zero or negative scale.
  return Math.max(0.01, s);
}

/**
 * The next ladder value above (`+1`) or below (`-1`) `scale`, clamped to the
 * ladder's ends. A value within 5 % of `scale` is skipped, so a step from a
 * fit scale of 0.249 goes to 0.33, not to an invisible 0.25.
 */
export function stepZoom(scale: number, dir: 1 | -1): number {
  const near = 1.05;
  if (dir > 0) return ZOOMS.find((z) => z > scale * near) ?? MAX_ZOOM;
  for (let i = ZOOMS.length - 1; i >= 0; i--) if (ZOOMS[i] < scale / near) return ZOOMS[i];
  return MIN_ZOOM;
}

/**
 * Where the image's left/top edge sits in the stage's scroll content: centred
 * when it is smaller than the stage, else `pad` in from the content's edge.
 */
export function frameOffset(stage: number, frame: number, pad = PAD): number {
  return Math.max(pad, (stage - frame) / 2);
}

export interface Anchor {
  nat: Size;
  stage: Size;
  /** The anchor point, relative to the stage's visible top-left. */
  at: { x: number; y: number };
  scroll: { left: number; top: number };
}

/** The scroll position after zooming `from` → `to` that keeps the image point under `at` in place. */
export function anchorScroll(from: number, to: number, a: Anchor): { left: number; top: number } {
  const axis = (natLen: number, stageLen: number, at: number, scroll: number) => {
    const point = (scroll + at - frameOffset(stageLen, natLen * from)) / from;
    return Math.max(0, point * to + frameOffset(stageLen, natLen * to) - at);
  };
  return {
    left: axis(a.nat.w, a.stage.w, a.at.x, a.scroll.left),
    top: axis(a.nat.h, a.stage.h, a.at.y, a.scroll.top),
  };
}
