import { describe, expect, it } from "vitest";
import { anchorScroll, extensionOf, fitScale, frameOffset, imageMime, MAX_ZOOM, MIN_ZOOM, PAD, stepZoom } from "./image";

describe("imageMime", () => {
  it("mirrors the Rust table", () => {
    const cases: Array<[string, string | null]> = [
      ["a.PNG", "image/png"],
      ["a.png", "image/png"],
      ["a.jpg", "image/jpeg"],
      ["a.jpeg", "image/jpeg"],
      ["a.gif", "image/gif"],
      ["a.webp", "image/webp"],
      ["a.bmp", "image/bmp"],
      ["a.ico", "image/x-icon"],
      ["a.svg", "image/svg+xml"],
      ["a.svgz", null],
      ["a.tiff", null],
      ["a.png.txt", null],
      [".png", null],
      ["png", null],
    ];
    for (const [name, want] of cases) expect(imageMime(name), name).toBe(want);
  });

  it("looks only at the file name, either separator", () => {
    expect(imageMime("C:\\Users\\x.d\\logo.svg")).toBe("image/svg+xml");
    expect(imageMime("C:\\Users\\x.png\\readme")).toBeNull();
    expect(imageMime("/a/b.png/c.txt")).toBeNull();
    expect(imageMime("C:\\a\\.png")).toBeNull();
  });

  it("extensionOf keeps the case as written", () => {
    expect(extensionOf("C:\\a\\Fake.WEBP")).toBe(".WEBP");
    expect(extensionOf("C:\\a\\.png")).toBe("");
  });
});

describe("fitScale", () => {
  const stage = { w: 800 + 2 * PAD, h: 600 + 2 * PAD };
  it("shrinks a big image to the stage less the padding", () => {
    expect(fitScale({ w: 1600, h: 600 }, stage)).toBe(0.5);
    expect(fitScale({ w: 800, h: 1200 }, stage)).toBe(0.5);
  });
  it("never enlarges a small one", () => {
    expect(fitScale({ w: 16, h: 16 }, stage)).toBe(1);
    expect(fitScale({ w: 800, h: 600 }, stage)).toBe(1);
  });
  it("respects a custom pad and survives degenerate input", () => {
    expect(fitScale({ w: 1000, h: 100 }, { w: 1000, h: 1000 }, 0)).toBe(1);
    expect(fitScale({ w: 1000, h: 100 }, { w: 1000, h: 1000 }, 100)).toBe(0.8);
    expect(fitScale({ w: 0, h: 0 }, stage)).toBe(1);
    expect(fitScale({ w: 100, h: 100 }, { w: 10, h: 10 })).toBeGreaterThan(0);
  });
});

describe("stepZoom", () => {
  it("walks the ladder", () => {
    expect(stepZoom(1, 1)).toBe(1.5);
    expect(stepZoom(1, -1)).toBe(0.75);
  });
  it("steps from an off-ladder fit scale to its neighbours", () => {
    expect(stepZoom(0.42, 1)).toBe(0.5);
    expect(stepZoom(0.42, -1)).toBe(0.33);
  });
  it("skips a ladder value too close to see", () => {
    expect(stepZoom(0.249, 1)).toBe(0.33);
    expect(stepZoom(0.26, -1)).toBe(0.1);
    expect(stepZoom(1.02, -1)).toBe(0.75);
    expect(stepZoom(0.98, 1)).toBe(1.5);
  });
  it("clamps at the ends", () => {
    expect(stepZoom(MAX_ZOOM, 1)).toBe(MAX_ZOOM);
    expect(stepZoom(MIN_ZOOM, -1)).toBe(MIN_ZOOM);
    expect(stepZoom(0.05, -1)).toBe(MIN_ZOOM);
    expect(stepZoom(0.05, 1)).toBe(MIN_ZOOM);
  });
});

describe("anchorScroll", () => {
  const nat = { w: 1000, h: 1000 };
  const stage = { w: 500, h: 500 };

  /** The image pixel under a stage point, for a scale and scroll. */
  const pixelAt = (scale: number, scroll: { left: number; top: number }, at: { x: number; y: number }) => ({
    x: (scroll.left + at.x - frameOffset(stage.w, nat.w * scale)) / scale,
    y: (scroll.top + at.y - frameOffset(stage.h, nat.h * scale)) / scale,
  });

  it("keeps the point under the cursor fixed from 1 to 2", () => {
    const at = { x: 120, y: 300 };
    const scroll = { left: 200, top: 50 };
    const next = anchorScroll(1, 2, { nat, stage, at, scroll });
    expect(pixelAt(2, next, at)).toEqual(pixelAt(1, scroll, at));
  });

  it("works from a centred (smaller than stage) image", () => {
    const at = { x: 250, y: 250 };
    const scroll = { left: 0, top: 0 };
    const before = pixelAt(0.25, scroll, at);
    const next = anchorScroll(0.25, 1, { nat, stage, at, scroll });
    expect(pixelAt(1, next, at)).toEqual(before);
  });

  it("never scrolls negative", () => {
    const next = anchorScroll(2, 0.25, { nat, stage, at: { x: 250, y: 250 }, scroll: { left: 0, top: 0 } });
    expect(next).toEqual({ left: 0, top: 0 });
  });
});
