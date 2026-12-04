// The CodeMirror editor: token colours from the lexer, wavy underlines for
// diagnostics with their messages on hover, and a highlight for the range
// hovered in the output panes.

import { basicSetup } from "codemirror";
import { indentWithTab } from "@codemirror/commands";
import { indentUnit } from "@codemirror/language";
import { EditorState, StateEffect, StateField, type Range } from "@codemirror/state";
import { Decoration, EditorView, hoverTooltip, keymap, type DecorationSet } from "@codemirror/view";

/** A UTF-16 range with a CSS class. */
export interface Mark {
  from: number;
  to: number;
  class: string;
}

/** A diagnostic in UTF-16 offsets, for the tooltip. */
export interface Problem {
  from: number;
  to: number;
  stage: string;
  severity: "error" | "warning";
  message: string;
}

/** On a touch screen, focusing the editor opens the on-screen keyboard, so
 *  selecting from an output pane does not focus it there. */
const TOUCH_QUERY = "(pointer: coarse)";

const setMarks = StateEffect.define<Mark[]>();
const setProblems = StateEffect.define<Problem[]>();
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

// Replaced with each report, which follows every edit, so the offsets are
// not mapped through changes.
const problemsField = StateField.define<Problem[]>({
  create: () => [],
  update(value, tr) {
    for (const e of tr.effects) if (e.is(setProblems)) return e.value;
    return value;
  },
});

const problemTooltip = hoverTooltip((view, pos) => {
  const hits = view.state.field(problemsField).filter((p) => p.from <= pos && pos <= p.to);
  if (hits.length === 0) return null;
  return {
    pos: Math.min(...hits.map((h) => h.from)),
    end: Math.max(...hits.map((h) => h.to)),
    above: true,
    create() {
      const dom = document.createElement("div");
      dom.className = "cy-tooltip";
      for (const h of hits) {
        const row = dom.appendChild(document.createElement("div"));
        row.className = "cy-tooltip-row";
        const stage = row.appendChild(document.createElement("span"));
        stage.className = `cy-tooltip-stage cy-tooltip-${h.severity}`;
        stage.textContent = h.stage;
        row.append(h.message);
      }
      return { dom };
    },
  };
});

export interface EditorHandle {
  view: EditorView;
  setMarks(marks: Mark[]): void;
  setProblems(problems: Problem[]): void;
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
  onRun?: () => void,
): EditorHandle {
  const customKeys = [
    indentWithTab,
    ...(onRun
      ? [
          {
            key: "Mod-Enter",
            run: () => {
              onRun();
              return true;
            },
          },
        ]
      : []),
  ];
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        keymap.of(customKeys),
        basicSetup,
        indentUnit.of("    "),
        marksField,
        hoverField,
        problemsField,
        problemTooltip,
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
    setProblems: (problems) => view.dispatch({ effects: setProblems.of(problems) }),
    setHover: (range) => view.dispatch({ effects: setHover.of(range) }),
    select(from, to) {
      view.dispatch({ selection: { anchor: from, head: to }, scrollIntoView: true });
      if (!matchMedia(TOUCH_QUERY).matches) view.focus();
    },
    replace(text) {
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
    },
    destroy: () => view.destroy(),
  };
}
