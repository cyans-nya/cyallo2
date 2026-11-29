// Shared playground state: the source, the latest report, and what is
// hovered or selected. Offsets in `hover` and `cursor` are byte offsets.

import type { Analyzer, AstNode, Report } from "./analysis";
import { SourceMap, type ByteRange } from "./offsets";
import { ENTRIES, SAMPLES, type Entry } from "./sample";

const STORAGE_KEY = "cyallo-playground-source";
const ENTRY_KEY = "cyallo-playground-entry";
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

function readStorage(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    // Storage can be unavailable (private windows); defaults are fine.
    return null;
  }
}

function writeStorage(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Ignore: saving is a convenience only.
  }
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
  report = $state<Report | null>(null);
  millis = $state(0);
  loadError = $state<string | null>(null);
  /** Range hovered in an output pane, shown in the editor. */
  hover = $state<ByteRange | null>(null);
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

  /** Set by the editor component, so a new sample can replace its text. */
  replaceEditorText: (text: string) => void = () => {};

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
    } catch (e) {
      this.loadError = String(e);
    }
  }

  shareUrl(): string {
    return `${location.origin}${location.pathname}#as=${this.entry}&code=${encodeSource(this.source)}`;
  }

  resetToSample() {
    this.replaceEditorText(SAMPLES[this.entry]);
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
