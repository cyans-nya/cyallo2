// Shared playground state: the source, the latest report, and what is
// hovered or selected. Offsets in `hover` and `cursor` are byte offsets.

import type { Analyzer, AstNode, Report, RunOutcome } from "./analysis";
import { SourceMap, type ByteRange } from "./offsets";
import { isOutputTab, type OutputTab, type TreeView } from "./output";
import { ENTRIES, SAMPLES, type Entry } from "./sample";

const STORAGE_KEY = "cyallo-playground-source";
const ENTRY_KEY = "cyallo-playground-entry";
/** Kept in session storage: a new browser tab starts on the first pane. */
const TAB_KEY = "cyallo-playground-tab";
const DEFAULT_TAB: OutputTab = "tokens";
/** The share link is `#as=<entry>&code=<base64url of the UTF-8 source>`. */
const DEFAULT_ENTRY: Entry = "file";

function encodeSource(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function decodeSource(encoded: string): string | null {
  try {
    const bin = atob(encoded.replace(/-/g, "+").replace(/_/g, "/"));
    return new TextDecoder().decode(Uint8Array.from(bin, (c) => c.charCodeAt(0)));
  } catch {
    return null;
  }
}

function isEntry(value: string | null): value is Entry {
  return ENTRIES.some((e) => e.value === value);
}

type StorageKind = "local" | "session";

// Reading `localStorage` or `sessionStorage` can itself throw, so it is done
// inside the `try`.
function storage(kind: StorageKind): Storage {
  return kind === "local" ? localStorage : sessionStorage;
}

function readStorage(key: string, kind: StorageKind = "local"): string | null {
  try {
    return storage(kind).getItem(key);
  } catch {
    // Storage can be unavailable (private windows); defaults are fine.
    return null;
  }
}

function writeStorage(key: string, value: string, kind: StorageKind = "local") {
  try {
    storage(kind).setItem(key, value);
  } catch {
    // Ignore: saving is a convenience only.
  }
}

function initialTab(): OutputTab {
  const saved = readStorage(TAB_KEY, "session");
  return isOutputTab(saved) ? saved : DEFAULT_TAB;
}

/** Something that went wrong outside the report: the module did not load,
 *  or it failed while analysing or running. `cause` is what was thrown. */
export type PlaygroundError =
  | { kind: "load"; cause: unknown }
  | { kind: "analyze"; cause: unknown }
  | { kind: "run"; cause: unknown };

/** The last run: what it did, how long it took, and the source it ran. */
export interface LastRun {
  outcome: RunOutcome;
  millis: number;
  source: string;
}

function initialState(): { entry: Entry; source: string } {
  const hash = new URLSearchParams(location.hash.slice(1));
  const hashEntry = hash.get("as");
  const hashCode = hash.get("code");
  if (hashCode !== null) {
    const source = decodeSource(hashCode);
    if (source !== null) return { entry: isEntry(hashEntry) ? hashEntry : DEFAULT_ENTRY, source };
  }
  const savedEntry = readStorage(ENTRY_KEY);
  const entry = isEntry(savedEntry) ? savedEntry : DEFAULT_ENTRY;
  return { entry, source: readStorage(STORAGE_KEY) ?? SAMPLES[entry] };
}

const initial = initialState();

class Playground {
  entry = $state<Entry>(initial.entry);
  source = $state(initial.source);
  /** Raw, not deeply reactive: each run replaces the whole report, and
   *  proxying every node of a large one made each keystroke slow. */
  report = $state.raw<Report | null>(null);
  millis = $state(0);
  error = $state<PlaygroundError | null>(null);
  /** The last time the Run button ran the source; runs happen only when
   *  asked, since a program may take a while. */
  lastRun = $state.raw<LastRun | null>(null);
  /** The output pane shown on the right. */
  tab = $state<OutputTab>(initialTab());
  /** Choices made inside the panes, kept while another pane is shown. */
  astView = $state<TreeView>("tree");
  hirView = $state<TreeView>("tree");
  hirMarked = $state(true);
  showTrivia = $state(false);
  /** Range hovered in an output pane, shown in the editor. */
  hover = $state.raw<ByteRange | null>(null);
  /** Cursor position in the editor, as a byte offset. */
  cursor = $state(0);
  map = $derived(new SourceMap(this.source));
  /** Set by the editor component, so panes can select text in it. */
  selectInEditor: (range: ByteRange) => void = () => {};

  private analyzer: Analyzer | null = null;

  attach(analyzer: Analyzer) {
    this.analyzer = analyzer;
    this.run();
  }

  failToLoad(cause: unknown) {
    this.error = { kind: "load", cause };
  }

  setTab(tab: OutputTab) {
    this.tab = tab;
    writeStorage(TAB_KEY, tab, "session");
  }

  /** Set by the editor component, so a new sample can replace its text. */
  replaceEditorText: (text: string) => void = () => {};

  /** Applies a diagnostic's suggested fix to the source. Byte offsets are
   *  turned into the editor's UTF-16 offsets, and the edits applied from the
   *  last to the first, so earlier ones keep their offsets. */
  applyFix(edits: { start: number; end: number; text: string }[]) {
    const map = this.map;
    let text = this.source;
    for (const e of [...edits].sort((a, b) => b.start - a.start)) {
      text = text.slice(0, map.utf16(e.start)) + e.text + text.slice(map.utf16(e.end));
    }
    this.replaceEditorText(text);
  }

  setSource(text: string) {
    this.source = text;
    writeStorage(STORAGE_KEY, text);
    this.run();
  }

  /** Switches what the source is parsed as. An unedited sample is swapped
   *  for the new kind's sample. */
  setEntry(entry: Entry) {
    const wasSample = this.source === SAMPLES[this.entry];
    this.entry = entry;
    writeStorage(ENTRY_KEY, entry);
    if (wasSample) this.replaceEditorText(SAMPLES[entry]);
    else this.run();
  }

  run() {
    if (!this.analyzer) return;
    try {
      const { report, millis } = this.analyzer.analyze(this.source, this.entry);
      this.report = report;
      this.millis = millis;
      if (this.error?.kind === "analyze") this.error = null;
    } catch (cause) {
      this.error = { kind: "analyze", cause };
    }
  }

  /** Runs `main` from the source, parsed as a whole file. */
  runMain() {
    if (!this.analyzer) return;
    const source = this.source;
    try {
      const { outcome, millis } = this.analyzer.run(source);
      this.lastRun = { outcome, millis, source };
      if (this.error?.kind === "run") this.error = null;
    } catch (cause) {
      this.error = { kind: "run", cause };
    }
  }

  shareUrl(): string {
    return `${location.origin}${location.pathname}#as=${this.entry}&code=${encodeSource(this.source)}`;
  }

  resetToSample() {
    this.replaceEditorText(SAMPLES[this.entry]);
  }

  /** Loads an example program, parsed as a whole file, and opens the pane
   *  worth seeing first. */
  loadExample(source: string, tab: OutputTab) {
    this.entry = "file";
    writeStorage(ENTRY_KEY, "file");
    this.replaceEditorText(source);
    this.setTab(tab);
  }
}

export const playground = new Playground();

/** True if `pos` lies inside `node` (start inclusive, end exclusive). */
export function contains(node: { start: number; end: number }, pos: number): boolean {
  return node.start <= pos && pos < node.end;
}

/** The path of nodes from `root` down to the deepest one containing `pos`. */
export function pathTo(root: AstNode, pos: number): Set<AstNode> {
  const path = new Set<AstNode>();
  let node: AstNode | undefined = root;
  while (node && contains(node, pos)) {
    path.add(node);
    node = node.children.find((c) => contains(c.node, pos))?.node;
  }
  return path;
}
