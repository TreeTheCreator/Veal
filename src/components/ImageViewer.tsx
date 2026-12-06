// Image viewer for the Files view (plan-25). The bytes arrive from the store
// (`fs_read_image` → ArrayBuffer) and are shown through a `blob:` object URL
// in an <img>, and only an <img>: an SVG then runs no script and fetches
// nothing. Never inline it, never put it in <object>/<iframe>, never
// navigate to the URL. The blob is same-origin with the app, so an SVG
// loaded as a document would have `invoke`.
//
// Fit (shrink only) is the default; Ctrl+wheel, Ctrl+= / Ctrl+- / Ctrl+0,
// the head's buttons and double-click zoom. New bytes from the watcher are
// decoded off-screen and swapped in, keeping the zoom when the size is the same.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { anchorScroll, extensionOf, fitScale, PAD, stepZoom, type Size } from "../files/image";
import { formatSize } from "../files/tree";

interface Props {
  /** True while the Files view is showing; the zoom keys are taken only then. */
  active: boolean;
  path: string;
  /** The `<project> / <b>rel</b>` label, rendered by CodeViewer. */
  label: ReactNode;
  bytes: ArrayBuffer;
  mime: string;
  size: number;
  gen: number;
  /** An SVG's "Source" button: switches the Files view to its text. */
  onSource?: () => void;
}

type Mode = { kind: "fit" } | { kind: "scale"; scale: number };

interface Shown {
  url: string;
  /** Natural size; 0 × 0 for an SVG with no width/height (sized to the stage then). */
  nat: Size;
}

export function ImageViewer({ active, path, label, bytes, mime, size, gen, onSource }: Props) {
  const stageRef = useRef<HTMLDivElement>(null);
  const [stage, setStage] = useState<Size>({ w: 0, h: 0 });
  const [shown, setShown] = useState<Shown | null>(null);
  const shownRef = useRef<Shown | null>(null);
  shownRef.current = shown;
  const [failed, setFailed] = useState(false);
  const [mode, setMode] = useState<Mode>({ kind: "fit" });
  /** A scroll position to apply after the next render (zoom anchoring). */
  const pendingScroll = useRef<{ left: number; top: number } | null>(null);

  // New bytes → a new object URL, decoded off-screen before it replaces the
  // shown one, so a watcher refresh never flashes blank.
  useEffect(() => {
    if (size === 0) return;
    const url = URL.createObjectURL(new Blob([bytes], { type: mime }));
    const img = new Image();
    let live = true;
    img.src = url;
    img.decode().then(
      () => {
        if (!live) return;
        const nat = { w: img.naturalWidth, h: img.naturalHeight };
        const prev = shownRef.current;
        // A different size means the old zoom no longer means anything.
        if (prev && (prev.nat.w !== nat.w || prev.nat.h !== nat.h)) setMode({ kind: "fit" });
        setFailed(false);
        setShown({ url, nat });
      },
      () => {
        URL.revokeObjectURL(url);
        if (live) setFailed(true);
      },
    );
    return () => {
      live = false;
      // Never shown (superseded before it decoded): nothing else will revoke it.
      // (Cleanup runs after the render that set `shownRef`, so the check is current.)
      if (shownRef.current?.url !== url) URL.revokeObjectURL(url);
    };
    // `gen` changes exactly when `bytes` does; keyed on it so a re-render never re-decodes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [gen]);

  // The shown URL is revoked once it is replaced, or on unmount.
  useEffect(() => {
    if (!shown) return;
    const url = shown.url;
    return () => URL.revokeObjectURL(url);
  }, [shown]);

  useLayoutEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => setStage({ w: el.clientWidth, h: el.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const intrinsic = !!shown && shown.nat.w > 0 && shown.nat.h > 0;
  // No intrinsic size (an SVG with only a viewBox): "natural" is the stage less the padding.
  const nat: Size = intrinsic ? shown!.nat : { w: Math.max(1, stage.w - 2 * PAD), h: Math.max(1, stage.h - 2 * PAD) };
  const fit = fitScale(nat, stage);
  const scale = mode.kind === "fit" ? fit : mode.scale;

  useLayoutEffect(() => {
    const el = stageRef.current;
    const s = pendingScroll.current;
    if (!el || !s) return;
    pendingScroll.current = null;
    el.scrollLeft = s.left;
    el.scrollTop = s.top;
  });

  /** Zooms to `to`, keeping the image point under `at` (stage coordinates; default the centre) in place. */
  const zoomTo = useCallback(
    (to: Mode, at?: { x: number; y: number }) => {
      const el = stageRef.current;
      if (!el || !shown) return;
      const next = to.kind === "fit" ? fit : to.scale;
      pendingScroll.current = anchorScroll(scale, next, {
        nat,
        stage,
        at: at ?? { x: stage.w / 2, y: stage.h / 2 },
        scroll: { left: el.scrollLeft, top: el.scrollTop },
      });
      setMode(to);
    },
    [fit, nat, scale, shown, stage],
  );
  const step = useCallback((dir: 1 | -1, at?: { x: number; y: number }) => zoomTo({ kind: "scale", scale: stepZoom(scale, dir) }, at), [scale, zoomTo]);
  const toggle = useCallback(
    (at?: { x: number; y: number }) => zoomTo(mode.kind === "fit" ? { kind: "scale", scale: 1 } : { kind: "fit" }, at),
    [mode.kind, zoomTo],
  );

  // Ctrl+= / Ctrl+- / Ctrl+0: only while an image shows here; WebView2's page zoom keeps them elsewhere.
  const keyRef = useRef({ step, zoomTo });
  keyRef.current = { step, zoomTo };
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey && !e.altKey && !e.metaKey)) return;
      if (e.key === "=" || e.key === "+") keyRef.current.step(1);
      else if (e.key === "-" || e.key === "_") keyRef.current.step(-1);
      else if (e.key === "0") keyRef.current.zoomTo({ kind: "scale", scale: 1 });
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active]);

  // Ctrl+wheel needs a non-passive listener to stop WebView2 zooming the page.
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      keyRef.current.step(e.deltaY < 0 ? 1 : -1, { x: e.clientX - r.left, y: e.clientY - r.top });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  // Drag to pan when the image overflows the stage.
  const drag = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const frameW = nat.w * scale;
  const frameH = nat.h * scale;
  const overflows = frameW + 2 * PAD > stage.w + 0.5 || frameH + 2 * PAD > stage.h + 0.5;

  const head = (
    <div className="viewer-head">
      <span className="viewer-path">{label}</span>
      <span className="grow" />
      {shown && !failed && <span>{intrinsic ? `${shown.nat.w} × ${shown.nat.h}` : "SVG · no fixed size"}</span>}
      <span>{formatSize(size)}</span>
      {shown && !failed && (
        <span className="zoom-group">
          <button className="btn ghost" onClick={() => step(-1)} title="Zoom out (Ctrl+−)">−</button>
          <button className="btn ghost zoom-label" onClick={() => toggle()} title="Toggle Fit / actual size">
            {Math.round(scale * 100)} %
          </button>
          <button className="btn ghost" onClick={() => step(1)} title="Zoom in (Ctrl+=)">+</button>
          <button className={`btn${mode.kind === "fit" ? " on" : ""}`} onClick={() => zoomTo({ kind: "fit" })} title="Fit to pane">
            Fit
          </button>
          <button
            className={`btn${mode.kind === "scale" && mode.scale === 1 ? " on" : ""}`}
            onClick={() => zoomTo({ kind: "scale", scale: 1 })}
            title="Actual size (Ctrl+0)"
          >
            1:1
          </button>
        </span>
      )}
      {onSource && (
        <button className="btn ghost" onClick={onSource} title="Show the SVG's text, to read or edit it">
          Source
        </button>
      )}
      <span className="pill">image</span>
    </div>
  );

  let body: ReactNode = null;
  if (size === 0) body = <div className="viewer-empty">Empty file</div>;
  else if (failed)
    body = <div className="viewer-empty">Couldn't decode this image — corrupt, or not really a {extensionOf(path) || "image"}</div>;
  else if (shown)
    body = (
      <div className="image-canvas" style={{ width: Math.max(stage.w, frameW + 2 * PAD), height: Math.max(stage.h, frameH + 2 * PAD) }}>
        <div className={`image-frame${scale >= 2 ? " pixelated" : ""}`} style={{ width: frameW, height: frameH }}>
          <img src={shown.url} alt="" draggable={false} />
        </div>
      </div>
    );

  return (
    <>
      {head}
      <div
        ref={stageRef}
        className={`image-stage${overflows ? " pannable" : ""}`}
        tabIndex={0}
        onDoubleClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          toggle({ x: e.clientX - r.left, y: e.clientY - r.top });
        }}
        onPointerDown={(e) => {
          if (e.button !== 0 || !overflows) return;
          const el = e.currentTarget;
          drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop };
          el.setPointerCapture(e.pointerId);
          el.classList.add("dragging");
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!d) return;
          e.currentTarget.scrollLeft = d.left - (e.clientX - d.x);
          e.currentTarget.scrollTop = d.top - (e.clientY - d.y);
        }}
        onPointerUp={(e) => {
          drag.current = null;
          e.currentTarget.classList.remove("dragging");
        }}
        onPointerCancel={(e) => {
          drag.current = null;
          e.currentTarget.classList.remove("dragging");
        }}
      >
        {body}
      </div>
    </>
  );
}
