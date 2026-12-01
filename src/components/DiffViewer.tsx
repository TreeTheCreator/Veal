// The Review view's diff (plan-23): a read-only CodeMirror with
// `unifiedMergeView`, the current file as the document and the base as the
// original. Clicking a line (its number or its text) opens a comment box
// under it; saved comments show as notes there. Removed lines are widgets
// and take no comments. Comments and the box are block widgets fed by one
// state effect, so the document is rebuilt only when the file changes.
import { unifiedMergeView } from "@codemirror/merge";
import { Compartment, EditorState, StateEffect, StateField, type Extension, type Range } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, highlightSpecialChars, lineNumbers, WidgetType } from "@codemirror/view";
import { useEffect, useRef } from "react";
import { languageFor } from "../files/lang";
import { viewerHighlight, viewerTheme } from "../files/theme";
import type { Comment } from "../review/model";

interface Handlers {
  onLine(line: number, code: string): void;
  onSave(text: string): void;
  onCancel(): void;
  onRemove(id: string): void;
}

interface Notes {
  comments: Comment[];
  draft: number | null;
}

const setNotes = StateEffect.define<Notes>();

class NoteWidget extends WidgetType {
  constructor(readonly c: Comment, readonly h: { current: Handlers }) {
    super();
  }
  eq(o: NoteWidget) {
    return o.c.id === this.c.id && o.c.text === this.c.text;
  }
  toDOM() {
    const el = document.createElement("div");
    el.className = "rv-note";
    const text = document.createElement("span");
    text.textContent = this.c.text;
    const x = document.createElement("button");
    x.className = "rv-x";
    x.title = "Delete comment";
    x.textContent = "×";
    x.onclick = () => this.h.current.onRemove(this.c.id);
    el.append(text, x);
    return el;
  }
  ignoreEvent() {
    return true;
  }
}

class DraftWidget extends WidgetType {
  constructor(readonly line: number, readonly h: { current: Handlers }) {
    super();
  }
  eq(o: DraftWidget) {
    return o.line === this.line;
  }
  toDOM() {
    const el = document.createElement("div");
    el.className = "rv-draft";
    const box = document.createElement("textarea");
    box.placeholder = `Comment on line ${this.line} · Ctrl+Enter saves · Esc cancels`;
    box.rows = 2;
    const save = () => box.value.trim() && this.h.current.onSave(box.value.trim());
    box.onkeydown = (e) => {
      e.stopPropagation();
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        save();
      } else if (e.key === "Escape") {
        e.preventDefault();
        this.h.current.onCancel();
      }
    };
    const row = document.createElement("div");
    row.className = "row";
    const cancel = document.createElement("button");
    cancel.className = "btn ghost";
    cancel.textContent = "Cancel";
    cancel.onclick = () => this.h.current.onCancel();
    const ok = document.createElement("button");
    ok.className = "btn primary";
    ok.textContent = "Comment";
    ok.onclick = save;
    row.append(cancel, ok);
    el.append(box, row);
    setTimeout(() => box.focus(), 0);
    return el;
  }
  ignoreEvent() {
    return true;
  }
}

function notesField(h: { current: Handlers }) {
  return StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(deco, tr) {
      deco = deco.map(tr.changes);
      for (const e of tr.effects) {
        if (!e.is(setNotes)) continue;
        const { doc } = tr.state;
        const ranges: Range<Decoration>[] = [];
        const at = (line: number) => doc.line(line).to;
        for (const c of e.value.comments) {
          if (c.line > doc.lines) continue;
          ranges.push(Decoration.widget({ widget: new NoteWidget(c, h), block: true, side: 1 }).range(at(c.line)));
        }
        const d = e.value.draft;
        if (d !== null && d <= doc.lines) {
          ranges.push(Decoration.widget({ widget: new DraftWidget(d, h), block: true, side: 2 }).range(at(d)));
        }
        deco = Decoration.set(ranges, true);
      }
      return deco;
    },
    provide: (f) => EditorView.decorations.from(f),
  });
}

interface Props {
  /** For the language. */
  name: string;
  original: string;
  current: string;
  comments: Comment[];
  draft: number | null;
  onLine(line: number, code: string): void;
  onSave(text: string): void;
  onCancel(): void;
  onRemove(id: string): void;
}

const langCompartment = new Compartment();

export function DiffViewer({ name, original, current, comments, draft, ...handlers }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const viewRef = useRef<EditorView | null>(null);
  const h = useRef<Handlers>(handlers);
  h.current = handlers;
  const notes = useRef<Notes>({ comments, draft });
  notes.current = { comments, draft };

  useEffect(() => {
    const v = new EditorView({ parent: host.current! });
    viewRef.current = v;
    return () => {
      v.destroy();
      viewRef.current = null;
    };
  }, []);

  // A new document when the file or either side changes.
  useEffect(() => {
    const v = viewRef.current;
    if (!v) return;
    const lineAt = (view: EditorView, pos: number) => {
      const line = view.state.doc.lineAt(pos);
      h.current.onLine(line.number, line.text);
    };
    const extensions: Extension = [
      lineNumbers({
        domEventHandlers: {
          click: (view, block) => (lineAt(view, block.from), true),
        },
      }),
      highlightSpecialChars(),
      EditorState.readOnly.of(true),
      EditorView.editable.of(false),
      EditorView.contentAttributes.of({ tabindex: "0" }),
      unifiedMergeView({ original, mergeControls: false, syntaxHighlightDeletions: true, collapseUnchanged: { margin: 3, minSize: 6 } }),
      notesField(h),
      EditorView.domEventHandlers({
        click(e, view) {
          const t = e.target as HTMLElement;
          if (t.closest(".cm-deletedChunk, .rv-note, .rv-draft, .cm-collapsedLines")) return false;
          if (!view.state.selection.main.empty) return false; // a drag that selected text
          const pos = view.posAtCoords({ x: e.clientX, y: e.clientY });
          if (pos === null) return false;
          lineAt(view, pos);
          return true;
        },
      }),
      langCompartment.of([]),
      viewerTheme,
      viewerHighlight,
    ];
    v.setState(EditorState.create({ doc: current, extensions }));
    v.dispatch({ effects: setNotes.of(notes.current) });
    const desc = languageFor(name);
    if (!desc) return;
    let live = true;
    desc.load().then(
      (support) => live && viewRef.current === v && v.dispatch({ effects: langCompartment.reconfigure(support) }),
      (e) => console.warn("language", desc.name, e),
    );
    return () => {
      live = false;
    };
  }, [name, original, current]);

  useEffect(() => {
    viewRef.current?.dispatch({ effects: setNotes.of({ comments, draft }) });
  }, [comments, draft]);

  return <div className="code review-diff" ref={host} />;
}
