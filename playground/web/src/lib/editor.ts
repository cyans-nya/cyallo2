// The CodeMirror editor: token colours from the lexer, wavy underlines for
// diagnostics, and a highlight for the range hovered in the output panes.

import { basicSetup } from "codemirror";
import { EditorState, StateEffect, StateField, type Range } from "@codemirror/state";
import { Decoration, EditorView, type DecorationSet } from "@codemirror/view";

/** A UTF-16 range with a CSS class. */
export interface Mark {
  from: number;
  to: number;
  class: string;
}

const setMarks = StateEffect.define<Mark[]>();
const setHover = StateEffect.define<{ from: number; to: number } | null>();

function build(marks: Mark[], docLen: number): DecorationSet {
  const ranges: Range<Decoration>[] = [];
  for (const m of marks) {
    const from = Math.min(m.from, docLen);
    const to = Math.min(m.to, docLen);
    if (to > from) ranges.push(Decoration.mark({ class: m.class }).range(from, to));
  }
  return Decoration.set(ranges, true);
}

const marksField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, tr) {
    let next = value.map(tr.changes);
    for (const e of tr.effects) if (e.is(setMarks)) next = build(e.value, tr.state.doc.length);
    return next;
  },
  provide: (f) => EditorView.decorations.from(f),
});

const hoverField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, tr) {
    let next = value.map(tr.changes);
    for (const e of tr.effects) {
      if (!e.is(setHover)) continue;
      const r = e.value;
      const len = tr.state.doc.length;
      next =
        r && Math.min(r.to, len) > Math.min(r.from, len)
          ? Decoration.set([
              Decoration.mark({ class: "cy-hover" }).range(
                Math.min(r.from, len),
                Math.min(r.to, len),
              ),
            ])
          : Decoration.none;
    }
    return next;
  },
  provide: (f) => EditorView.decorations.from(f),
});

export interface EditorHandle {
  view: EditorView;
  setMarks(marks: Mark[]): void;
  setHover(range: { from: number; to: number } | null): void;
  select(from: number, to: number): void;
  replace(text: string): void;
  destroy(): void;
}

export function createEditor(
  parent: HTMLElement,
  doc: string,
  onChange: (text: string) => void,
  onCursor: (pos: number) => void,
): EditorHandle {
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        basicSetup,
        marksField,
        hoverField,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) onChange(u.state.doc.toString());
          if (u.selectionSet || u.docChanged) onCursor(u.state.selection.main.head);
        }),
        EditorView.theme({
          "&": { height: "100%", fontSize: "13px" },
          ".cm-scroller": { fontFamily: "var(--font-mono)" },
        }),
      ],
    }),
  });
  return {
    view,
    setMarks: (marks) => view.dispatch({ effects: setMarks.of(marks) }),
    setHover: (range) => view.dispatch({ effects: setHover.of(range) }),
    select(from, to) {
      view.dispatch({ selection: { anchor: from, head: to }, scrollIntoView: true });
      view.focus();
    },
    replace(text) {
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
    },
    destroy: () => view.destroy(),
  };
}
