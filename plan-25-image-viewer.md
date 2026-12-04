# Veal — plan for step 25: Image viewer in the Files view

Status: APPROVED 2026-12-04 (all ten decisions as recommended). Built and accepted 2026-12-04 on branch `image-viewer`; see Findings.

Scope: the Files view shows images. `png`, `jpg`/`jpeg`, `gif`, `webp`,
`bmp`, `ico` and `svg` open in an image viewer instead of CodeMirror — fit
to pane, zoom, actual size, dimensions and file size in the head, a
checkerboard behind transparency — and refresh when the watcher reports a
change. Image files never reach the text editor and are never written.
Nothing else moves: the tree model, the watcher, the Review view (binary
diffs still say "Binary file — not shown"), the schema and the Tauri config.

## Root cause (today)

Tree click → `useFiles.openFile` → `read()` → `fs.read` → `fs_read` →
`fs::read` (`fs.rs`). That path is text-only by design (plan-04, decision 5):

- size over `READ_CAP` (2 MiB) → `too large: N bytes`, before reading;
- a NUL in the first 8 KiB → `binary`. PNG (`89 50 4E 47 0D 0A 1A 0A 00 00 00 0D`),
  ICO (`00 00 01 00`), JPEG (`FF D8 FF E0 00 10`), BMP, GIF and WebP all have
  one in their header — checked on `icons/32x32.png`, `icons/icon.ico` and
  `mockup/veal-launch-poster.png`.

The store records `{ status: "error", error: "binary" }` and `CodeViewer`'s
`describeError` prints "Binary file — not shown". There is no non-text
`FileState` variant and no non-CodeMirror body in `CodeViewer`, so even if
bytes arrived nothing could show them. SVG is text, so it passes the sniff
and opens as XML in CodeMirror — with an Edit button that can save over it.
An image without a NUL in its first 8 KiB would open as `lossy` text
(plan-16), read-only.

## Dependencies

| Side | Package   | Version | Purpose                                                              |
|------|-----------|---------|----------------------------------------------------------------------|
| Rust | imagesize | 0.15.0  | Width × height from the header only (png/jpeg/gif/webp/bmp/ico), for the pixel cap |

Version checked against crates.io on 2026-12-04. No JS packages.

Considered and rejected:
- **The asset protocol** (`convertFileSrc` → `http://asset.localhost/…`).
  Needs the `protocol-asset` feature on `tauri`, `app.security.assetProtocol`
  with a glob `scope` in `tauri.conf.json` (kept in step with pinned projects
  at runtime through `asset_protocol_scope()` on pin/unpin), and — once a CSP
  exists — `img-src asset: http://asset.localhost`. It bypasses `fs::confine`:
  a second route from the webview to the disk, live for every scoped path.
  The browser cache would also need a `?mtime=` buster to see watcher changes.
  Its one gain, streaming without an IPC copy, matters little under a 32 MiB cap.
- **Base64 in a JSON string.** 33 % larger, a JSON parse and an `atob` copy;
  `pty_read` already returns raw bytes through `tauri::ipc::Response`, which
  arrives in JS as an `ArrayBuffer`.
- **`data:` URLs.** Same base64 cost, and the whole string sits in the DOM
  attribute. A `blob:` object URL holds the bytes once.
- **Decoding in Rust** (`image` crate → RGBA → canvas). A large dependency
  to do worse what WebView2 already does (no SVG, no animated GIF/WebP).
- **`tauri-plugin-fs` `readFile`.** Same reasoning as plan-04, decision 1.

## How the bytes reach the webview

`fs_read_image` returns the file's bytes as a `tauri::ipc::Response` (as
`pty_read` does). JS gets an `ArrayBuffer`, wraps it in a `Blob` with the
mime type from the extension, and `ImageViewer` shows
`<img src={URL.createObjectURL(blob)}>`. The component owns the URL: created
in an effect keyed on `gen`, revoked on change and unmount. The store holds
the bytes, not the URL, so tests need no `URL.createObjectURL`.

**CSP / capabilities: no change.** `app.security.csp` is `null`, so `blob:`
images load. App commands are not ACL-gated (`build.rs` calls plain
`tauri_build::build()` with no app manifest), same as every other `fs_*`
command. If a CSP is ever introduced it must carry `img-src 'self' blob:`;
that line is recorded here.

**SVG safety.** SVG is only ever an `<img>` source. WebView2 then renders it
in secure mode: no script, no event handlers, no external fetches (`href` to
http or other files), no `<foreignObject>` interaction. It is never inlined
(`dangerouslySetInnerHTML`), never put in `<object>` / `<embed>` /
`<iframe>`, never navigated to. A `blob:` URL is same-origin with the app, so
an SVG loaded as a *document* would run scripts with access to `invoke` —
that is why the `<img>`-only rule is absolute. The blob type must be
`image/svg+xml`; Chromium sniffs raster formats but not SVG.

## Rust (`src-tauri/src/fs.rs`)

```rust
pub const IMAGE_CAP: u64 = 32 * 1024 * 1024;
pub const PIXEL_CAP: u64 = 64_000_000;           // ~256 MB as RGBA once decoded
pub fn image_mime(path: &Path) -> Option<&'static str>;   // extension, case-insensitive
pub fn read_image(path: &Path) -> Result<Vec<u8>, String>;
pub fn stat(path: &Path) -> Result<Stat, String>;          // Stat { size, mtime }
```

- `image_mime`: `png` → `image/png`, `jpg`/`jpeg` → `image/jpeg`,
  `gif`/`webp`/`bmp` → `image/…`, `ico` → `image/x-icon`, `svg` →
  `image/svg+xml`; anything else `None`. A name with no stem (`.png`) is
  `None`. Mirrored in `src/files/image.ts` (like `validate_name` ↔ `names.ts`).
- `read_image`: `image_mime` `None` → `not an image`. Size check before
  reading: over `IMAGE_CAP` → `too large: N bytes`. Then read; for raster
  formats `imagesize::blob_size(&bytes)` → `w × h > PIXEL_CAP` →
  `too many pixels: W x H`. A header `imagesize` cannot parse is not an
  error — the `<img>` decode reports it. SVG skips the pixel check (`<img>`
  rasterises it at displayed size).
- `stat`: `metadata()` → `{ size, mtime: mtime_ms }`. Lets the watcher's
  quiet re-read skip re-sending an unchanged 30 MB file.
- **Never written, never read as text:** `fs::read` on a path with
  `image_mime` `Some` → `Err("image")`; `fs::write` on one →
  `Err("image files are not written from Veal")`, checked first, before the
  mtime check. The frontend never makes either call; these make sure a stale
  or buggy caller can't either.

Commands in `lib.rs`, confined like the rest:
`fs_read_image(db, path) -> Result<Response, String>` (`Response::new(bytes)`)
and `fs_stat(db, path) -> Result<Stat, String>`, both `#[tauri::command(async)]`.

## Frontend

### `src/fs.ts`

`Stat { size, mtime }`; `fs.readImage(path) → Promise<ArrayBuffer>`,
`fs.stat(path) → Promise<Stat>`.

### `src/files/image.ts` (pure, vitest-tested)

- `imageMime(name): string | null` — the Rust table, mirrored.
- Zoom maths, so the component holds no arithmetic:
  - `ZOOMS = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1, 1.5, 2, 3, 4, 6, 8, 12, 16, 24, 32]`
  - `fitScale(nat, pane, pad = 32)` → `min(1, (paneW−pad)/w, (paneH−pad)/h)`
    — fit shrinks large images, never enlarges small ones (a 16×16 icon
    stays 16×16; zoom in for detail).
  - `stepZoom(scale, +1 | −1)` → next ladder value strictly above/below
    (from a fit scale like 0.42 it steps to 0.5 / 0.33).
  - `anchorScroll(oldScale, newScale, cursor, scroll)` → new
    `scrollLeft/Top` keeping the pixel under the cursor fixed.

### `src/files/store.ts`

New `FileState` variant:

```ts
| { status: "image"; bytes: ArrayBuffer; mime: string; size: number; mtime: number; gen: number }
```

- `read()` branches first on `imageMime(path)`:
  - open (not quiet) → `loading` → `Promise.all([fs.stat, fs.readImage])`
    → `image` state, new `gen`; error → `{ status: "error" }` as today.
  - quiet (watcher / Refresh) → `fs.stat` only; same `mtime` + `size` →
    no-op; otherwise `fs.readImage` → new `image` state. A stat error
    (deleted) → `error`, as for text.
  - Drafts/conflicts do not apply: an image never has a draft.
- `setEditing(on)` and `markDirty` are ignored for an image path; `save`
  returns false for one without calling `fs.write`. (The `loaded`-status
  guards already block them; these make the rule explicit.)
- `rename`: renaming a **dirty** file to an image name is refused with a
  toast ("Save or discard your edits first") — otherwise the draft would be
  re-keyed to a path that can never be saved. Renaming the open file across
  the text/image boundary (`a.txt` → `a.svg` or back) re-reads it
  non-quietly so the right viewer takes over.
- Memory: each project keeps the bytes of its open image (≤ 32 MiB each), as
  it keeps its open text today. `forget` and switching files drop them.

### `CodeViewer`

- `file.status === "image"` renders `<ImageViewer>` where `<Editor>` goes.
  The head's Edit/Save/Discard block only renders for `loaded`, so images
  get no Edit button.
- Head for an image: `<project> / <b>rel</b>` · grow · `1920 × 1080` (from
  `ImageViewer` once decoded) · `1.2 MB` · zoom group `[−] [63 %] [+]  [Fit]
  [1:1]` · pill `image`. The percentage is a label; clicking it toggles
  Fit ↔ 1:1.
- `describeError` gains: `too large` on an image → "48.0 MB — images cap at
  32 MB"; `too many pixels: W x H` → "20000 × 20000 — over the
  64-megapixel cap"; `image` → "Image" (unreachable, safety).
- The window-level `Ctrl+F` handler also `preventDefault`s while an image is
  shown, so WebView2's find bar never opens over it (today it falls through
  when there is no `EditorView`).

### `ImageViewer` (`src/components/ImageViewer.tsx`)

- Owns the object URL (effect on `gen`; revoke on cleanup).
- **Stage** `.image-stage`: `overflow: auto`, `--bg`. Image smaller than the
  stage is centred (grid `place-items: center`); larger scrolls, and
  dragging pans (pointer capture, `cursor: grab`/`grabbing`). Scrollbars
  pan too.
- **Frame** `.image-frame` around the `<img>`, sized to the displayed size
  `nat × scale`, with the checkerboard as its background (so the board is
  exactly under the image, not the whole stage): `conic-gradient` 8 px
  squares in two theme tokens (`--panel` / `--panel-2`), correct in light
  and dark.
- **Modes:** `fit` (default on open; recomputed by a `ResizeObserver` on the
  stage) or a fixed `scale`. Ctrl+wheel and `Ctrl+=`/`Ctrl+-` step the
  ladder and switch to fixed; wheel zoom anchors on the cursor, keys/buttons
  on the centre. `Ctrl+0` → 1:1. Double-click toggles Fit ↔ 1:1 at the
  clicked point. These keys are handled (and `preventDefault`ed) only while
  an image is shown in the visible Files view; elsewhere WebView2's page
  zoom keeps them.
- `image-rendering: pixelated` at scale ≥ 2 so icons and pixel art stay
  crisp; photos at 150 % stay smooth.
- **Watcher refresh without a flash:** the new URL is decoded off-screen
  (`new Image()` + `decode()`) and swapped in when ready; the mode is kept,
  and a fixed scale + scroll position are kept if the dimensions did not
  change (an agent re-rendering `chart.png` keeps your zoom).
- **States:** loading → the 150 ms blank then "Loading…" (shared with
  text); size 0 → "Empty file"; `<img>` `onError` / `decode()` rejection →
  "Couldn't decode this image — corrupt, or not really a .webp" (with the
  real extension). An SVG with no intrinsic size (`naturalWidth === 0`) is
  sized to the pane, zoom is relative to that, and the head reads `SVG ·
  no fixed size` instead of dimensions.
- Animated GIF/WebP animate (WebView2 default); no play/pause.

### `FileTree`

Image rows get a new `image` icon (`Icon.tsx`: frame + mountain + sun,
stroke style like `file`). Click behaviour unchanged.

### `styles.css`

`.image-stage`, `.image-frame` (checkerboard), `.image-frame.pixelated`,
`.zoom-group` (reuses `.btn`, mono 12 px tabular-nums label).

## Tests

- Rust `cargo test` (`fs.rs`, tempdir):
  - `image_mime`: `a.PNG` → png, `a.jpeg` → jpeg, `a.svg` → svg+xml,
    `a.svgz`/`a.tiff`/`a.png.txt`/`.png` → `None`.
  - `read_image` returns the exact bytes of an embedded 1×1 PNG; a
    `set_len(IMAGE_CAP + 1)` sparse file → `too large: …` without reading;
    a hand-built PNG header (signature + IHDR claiming 10000×10000) →
    `too many pixels: 10000 x 10000`; `a.txt` → `not an image`; a corrupt
    `.png` (random bytes) → `Ok` (decode is the webview's job).
  - `read` on a `.png` → `image`; on a `.svg` holding `<svg/>` → `image`.
  - `write` to `x.png` and `x.svg` → refused, file bytes untouched, no
    `.veal-tmp` left; with `expected_mtime: None` still refused.
  - `stat` matches `metadata()` size and `mtime_ms`.
- vitest `files/image.test.ts`: the `imageMime` table (same cases as Rust);
  `fitScale` (big image shrinks, small one stays 1, padding respected);
  `stepZoom` (1 → 1.5 / 0.75, 0.42 → 0.5 / 0.33, clamped at 0.1 and 32);
  `anchorScroll` keeps the cursor's image point fixed across 1 → 2.
- vitest `files/store.test.ts` (mocked `fs`, gains `readImage` / `stat`):
  - opening `logo.png` calls `stat` + `readImage`, never `read`; state is
    `image` with the mime and size.
  - `setEditing(on)` / `markDirty` on it do nothing; `save` → false, `write`
    not called.
  - `onChanged` with an unchanged `stat` → no `readImage`, same `gen`; with
    a newer `mtime` → `readImage`, new `gen`; a `stat` rejection → `error`.
  - renaming a dirty `a.txt` to `a.png` is refused with a toast and the
    draft stays at `a.txt`; renaming the open clean `a.txt` to `a.svg`
    re-reads it as an image.
  - `forget` drops the image state.

## Acceptance (manual, dev window)

1. `mockup/veal-launch-poster.png` → the poster, fitted to the pane, head
   `… · W × H · N KB · [−] NN % [+] [Fit] [1:1] · IMAGE`; no Edit button.
2. `[1:1]` → actual size, scrollbars, drag pans; `[Fit]` → back. Ctrl+wheel
   zooms around the pointer; `Ctrl+=`/`Ctrl+-` step; `Ctrl+0` → 100 %;
   double-click toggles. In the Terminal view `Ctrl+=` still zooms the page.
3. `src-tauri/icons/icon.ico` and `32x32.png` → transparency over the
   checkerboard; zoom to 800 % → crisp pixels, not blurred.
4. A `.jpg`, an animated `.gif` (animates), a `.webp`, a `.bmp` — each shows,
   correct dimensions.
5. An SVG with `<script>alert(1)</script>`, an `onload=` handler and an
   `<image href="https://…">` → renders, no alert, no outbound request. An
   SVG with only a `viewBox` → fitted, head `SVG · no fixed size`. No Edit
   button on any SVG.
6. In a pane, overwrite the open PNG (`Copy-Item other.png open.png`) → the
   view updates within the watcher debounce, no blank flash, zoom kept if
   same size. Delete it → the read error, as for text.
7. A 40 MB PNG → "40.0 MB — images cap at 32 MB". A crafted 20000×20000
   PNG → the megapixel message. A text file renamed `fake.webp` → the decode
   message. An empty `new.svg` created with ＋ File → "Empty file".
8. `Ctrl+S` / `Ctrl+F` with an image open → no WebView2 dialog or find bar.
9. Edit `notes.txt` (dirty), F2 → `notes.png` → toast, still `notes.txt`
   with its draft. Clean `a.txt` → F2 `a.svg` → image viewer takes over.
10. Switch projects and back → same image open (Fit). Relaunch → restored
    open file is an image and shows (plan-11 persistence).
11. `pnpm test`, `cargo test`, `pnpm build` green.
12. Commit: `Files view: image viewer for png/jpg/gif/webp/bmp/ico/svg, never editable`.

## Findings during acceptance (2026-12-04)

Run in a dev window under the test identity (`--config
src-tauri/tauri.test.conf.json`, debug daemon pipe), driven over WebView2's
remote-debugging port against a scratch project of test images.

- Every format opened as planned: poster PNG fitted at 25 % (`2560 × 2600`),
  JPEG / WebP / BMP `1200 × 800` at 62 %, animated GIF, ICO `256 × 256`
  (Chromium picks the largest entry). 40 MB PNG → the cap message;
  20000 × 20000 header → the megapixel message; text in `fake.webp` → the
  decode message; empty `empty.svg` → "Empty file". No Edit button and no
  CodeMirror on any image; `notes.txt` still opens in the editor.
- `evil.svg` (inline `<script>`, `onload=`, external `<image href>`)
  rendered with no request to its URLs in the network log and the page title
  unchanged.
- **WebView2 reports 300 × 150 for an SVG with only a `viewBox`**, so the
  `SVG · no fixed size` branch does not trigger in practice; it stays as a
  fallback.
- **Zoom stepping from a fit scale was invisible:** fit 0.249 → `Ctrl+=` →
  0.25. `stepZoom` now skips ladder values within 5 % of the current scale
  (0.249 → 0.33); tested.
- **The checkerboard was nearly invisible in dark mode** with `--panel` /
  `--panel-2`. The squares are now `--text` mixed into `--bg` at 7 % and 16 %,
  which reads in both themes.
- Watcher refresh: overwriting the open PNG from outside swapped in the new
  image, updated the head's size, and kept a 150 % zoom.
- Opening an image sends `fs_stat` then `fs_read_image` one after the other,
  not in parallel as the plan said: simpler, and one local round trip.
- In dev, StrictMode runs the decode effect twice, so the first object URL is
  revoked mid-decode and shows as a failed `blob:` request. Harmless, and
  absent in a release build.

## Known unknowns

- (Resolved in acceptance: WebView2 reports 300 × 150.) What WebView2 reports as `naturalWidth` for an SVG with only a `viewBox`
  (0, or 300×150). Both are handled; the head text is decided in acceptance.
- Very complex SVGs (hundreds of thousands of paths) may be slow to
  rasterise at high zoom. No cap beyond the 32 MiB byte cap.
- Multi-size `.ico`: Chromium picks one entry (usually the largest); the head
  shows that entry's dimensions, not a list.

## Decisions to confirm

1. **Bytes over IPC (`tauri::ipc::Response` → `ArrayBuffer` → `Blob` →
   `blob:` URL), not the asset protocol.** Keeps `fs::confine` as the only
   route to the disk; no Tauri config or CSP change. Alternative: asset
   protocol (streams, but scope management, a cache buster and a second
   unconfined route).
2. **Formats by extension only:** png, jpg, jpeg, gif, webp, bmp, ico, svg. A
   misnamed file shows the decode error; an extensionless image still says
   "Binary file". Alternative: magic-byte sniffing in Rust for extensionless
   images.
3. **SVG is always an image, never text** — no source view, no editing from
   Veal (edit it in a terminal). Alternative: a read-only "Source" toggle
   showing the XML in CodeMirror (relaxes "never in the text editor").
4. **Caps: 32 MiB on disk, 64 megapixels decoded (raster, via `imagesize`).**
   Alternative: byte cap only, no new crate.
5. **Fit shrinks only, never enlarges.** Small icons open at 100 %.
   Alternative: fit also scales up.
6. **Zoom keys (`Ctrl+=`, `Ctrl+-`, `Ctrl+0`, Ctrl+wheel) are taken over only
   while an image is shown** in the visible Files view; WebView2 page zoom
   keeps them elsewhere.
7. **Defence in depth in Rust:** `fs::read` refuses image paths (`image`),
   `fs::write` refuses them outright (`None` mtime included). Alternative:
   frontend guards only.
8. **Watcher refresh = stat first, bytes only if mtime/size changed, swapped
   in after an off-screen decode**, keeping zoom/scroll when dimensions match.
9. **Renaming a dirty text file to an image name is refused.** Alternative:
   allow it and orphan the draft (the close guard would list an unsaveable
   file).
10. **No extras in this step:** no copy-image, rotate, image diff in the
    Review view, colour picker or GIF play/pause.

## Addendum: SVG source view

SVG is text that projects edit by hand, so an SVG opens as a picture with a
**Source** button in the head that switches to the ordinary text viewer, where
Edit and Save work as for any file. **Preview** switches back; it is refused
while the source has unsaved edits. The choice is per file, kept in
`ProjectFiles.source` (moved by renames, dropped by deletes, not persisted).
Rust refuses to read or write only raster images (`fs::is_raster`); the
picture is still only ever an `<img>`, so the SVG safety rules above hold.
