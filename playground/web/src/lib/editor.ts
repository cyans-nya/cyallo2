// The CodeMirror editor: token colours from the lexer, wavy underlines and
// gutter markers for diagnostics with rich hover tooltips, F8 problem cycling,
// and a highlight for the range hovered in the output panes.

import { basicSetup } from "codemirror";
import { indentWithTab } from "@codemirror/commands";
import { indentUnit } from "@codemirror/language";
import {
  EditorState,
  RangeSetBuilder,
  StateEffect,
  StateField,
  type Range,
} from "@codemirror/state";
import {
  Decoration,
  EditorView,
  gutter,
  GutterMarker,
  hoverTooltip,
  keymap,
  type DecorationSet,
} from "@codemirror/view";

/** A UTF-16 range with a CSS class. */
export interface Mark {
  from: number;
  to: number;
  class: string;
}

/** A diagnostic in UTF-16 offsets, for the gutter, tooltips and F8 cycling. */
export interface Problem {
  from: number;
  to: number;
  stage: string;
  severity: "error" | "warning";
  code: string | null;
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

class ProblemGutterMarker extends GutterMarker {
  severity: "error" | "warning";
  count: number;
  title: string;

  constructor(severity: "error" | "warning", count: number, title: string) {
    super();
    this.severity = severity;
    this.count = count;
    this.title = title;
  }

  eq(other: ProblemGutterMarker): boolean {
    return (
      this.severity === other.severity && this.count === other.count && this.title === other.title
    );
  }

  toDOM() {
    const dot = document.createElement("span");
    dot.className = `cy-gutter-dot cy-gutter-${this.severity}`;
    dot.title = this.title;
    dot.setAttribute("aria-label", this.title);
    return dot;
  }
}

const problemGutter = gutter({
  class: "cy-diag-gutter",
  markers(view) {
    const problems = view.state.field(problemsField);
    if (problems.length === 0) return new RangeSetBuilder<GutterMarker>().finish();
    const doc = view.state.doc;
    const byLine = new Map<number, { severity: "error" | "warning"; messages: string[] }>();
    for (const p of problems) {
      const pos = Math.min(Math.max(0, p.from), doc.length);
      const lineStart = doc.lineAt(pos).from;
      const entry = byLine.get(lineStart);
      if (entry) {
        if (p.severity === "error") entry.severity = "error";
        entry.messages.push(`[${p.stage}] ${p.message}`);
      } else {
        byLine.set(lineStart, { severity: p.severity, messages: [`[${p.stage}] ${p.message}`] });
      }
    }
    const builder = new RangeSetBuilder<GutterMarker>();
    const sorted = [...byLine.entries()].sort((a, b) => a[0] - b[0]);
    for (const [lineFrom, info] of sorted) {
      builder.add(
        lineFrom,
        lineFrom,
        new ProblemGutterMarker(info.severity, info.messages.length, info.messages.join("\n")),
      );
    }
    return builder.finish();
  },
  domEventHandlers: {
    mousedown(view, line) {
      const problems = view.state.field(problemsField);
      const hit = problems.find((p) => p.from >= line.from && p.from <= line.to);
      if (!hit) return false;
      const docLen = view.state.doc.length;
      view.dispatch({
        selection: { anchor: Math.min(hit.from, docLen), head: Math.min(hit.to, docLen) },
        scrollIntoView: true,
      });
      return true;
    },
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

        const header = row.appendChild(document.createElement("div"));
        header.className = "cy-tooltip-header";

        const dot = header.appendChild(document.createElement("span"));
        dot.className = `cy-tooltip-dot cy-tooltip-dot-${h.severity}`;

        const stage = header.appendChild(document.createElement("span"));
        stage.className = `cy-tooltip-stage cy-tooltip-${h.severity}`;
        stage.textContent = h.stage;

        if (h.code) {
          const code = header.appendChild(document.createElement("code"));
          code.className = "cy-tooltip-code";
          code.textContent = h.code;
        }

        const msg = row.appendChild(document.createElement("div"));
        msg.className = "cy-tooltip-msg";
        msg.textContent = h.message;
      }
      return { dom };
    },
  };
});

/** Jumps to the next or previous diagnostic in the editor (F8 / Shift+F8). */
function jumpProblem(view: EditorView, dir: 1 | -1): boolean {
  const problems = [...view.state.field(problemsField)].sort((a, b) => a.from - b.from);
  if (problems.length === 0) return false;
  const cursor = view.state.selection.main.head;
  let target: Problem | undefined;
  if (dir === 1) {
    target = problems.find((p) => p.from > cursor) ?? problems[0];
  } else {
    target = [...problems].reverse().find((p) => p.from < cursor) ?? problems[problems.length - 1];
  }
  const docLen = view.state.doc.length;
  view.dispatch({
    selection: { anchor: Math.min(target.from, docLen), head: Math.min(target.to, docLen) },
    scrollIntoView: true,
  });
  return true;
}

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
    { key: "F8", run: (v: EditorView) => jumpProblem(v, 1) },
    { key: "Shift-F8", run: (v: EditorView) => jumpProblem(v, -1) },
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
        problemGutter,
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
