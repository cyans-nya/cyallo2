// Shared playground state: the source, the latest report, and what is
// hovered or selected. Offsets in `hover` and `cursor` are byte offsets.

import type { Analyzer, AstNode, Report, RunOutcome } from "./analysis";
import { SourceMap, type ByteRange } from "./offsets";
import {
  isOutputTab,
  isPipelineStage,
  type OutputTab,
  type PipelineStage,
  type TreeView,
} from "./output";
import { collectProblems, countBySeverity, type ProblemStage } from "./problems";
import { ENTRIES, SAMPLES, type Entry } from "./sample";
import type { RunMessage, RunRequest } from "./run.worker";

const STORAGE_KEY = "cyallo-playground-source";
const ENTRY_KEY = "cyallo-playground-entry";
const WORK_LIMIT_KEY = "cyallo-playground-work-limit";
/** Kept in session storage: a new browser tab starts on the default pane. */
const TAB_KEY = "cyallo-playground-tab";
const STAGE_KEY = "cyallo-playground-stage";
const DEFAULT_TAB: OutputTab = "run";
const DEFAULT_STAGE: PipelineStage = "ast";
/** Wait this long before showing running/Stop indicators, so fast runs don't flash. */
const RUNNING_INDICATOR_DELAY_MS = 150;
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

function initialNav(entry: Entry): { tab: OutputTab; stage: PipelineStage } {
  const savedTab = readStorage(TAB_KEY, "session");
  const rawStage = readStorage(STAGE_KEY, "session");
  const savedStage: PipelineStage = isPipelineStage(rawStage) ? rawStage : DEFAULT_STAGE;

  if (savedTab === "diagnostics") return { tab: "problems", stage: savedStage };
  if (isPipelineStage(savedTab)) return { tab: "pipeline", stage: savedTab };
  if (isOutputTab(savedTab)) return { tab: savedTab, stage: savedStage };
  return { tab: entry === "file" ? DEFAULT_TAB : "pipeline", stage: savedStage };
}

/** Something that went wrong outside the report: the module did not load,
 *  or it failed while analysing or running. `cause` is what was thrown. */
export type PlaygroundError =
  | { kind: "load"; cause: unknown }
  | { kind: "analyze"; cause: unknown }
  | { kind: "run"; cause: unknown };

/** The last run: the source it ran, what it printed so far, and, once it
 *  ended, how and how long it took. */
export interface LastRun {
  /** Null while it runs. */
  outcome: RunOutcome | null;
  millis: number;
  source: string;
  /** What the program printed through `debug`, as it came. */
  printed: string;
  /** More was printed than the worker sends. */
  cut: boolean;
  /** When it started, from `performance.now()`. */
  started: number;
}

/** A work limit the Run pane offers: the most work a run may do, in bytes
 *  of code as the interpreter's budgets count them, or null for none. The
 *  times are measured in a browser on the tight loop `loop { i = i & 1; }`;
 *  other code differs. */
export interface WorkLimit {
  work: number | null;
  /** The amount, short: `360M`. */
  label: string;
  /** About how long a tight loop takes to reach it. */
  time: string;
}

export const WORK_LIMITS: readonly WorkLimit[] = [
  { work: 36_000_000, label: "36M", time: "~0.05 s" },
  { work: 360_000_000, label: "360M", time: "~0.5 s" },
  { work: 3_600_000_000, label: "3.6G", time: "~5 s" },
  { work: 36_000_000_000, label: "36G", time: "~50 s" },
  { work: null, label: "None", time: "Unlimited" },
];

const DEFAULT_WORK_LIMIT = WORK_LIMITS[1];

function initialWorkLimit(): WorkLimit {
  const saved = readStorage(WORK_LIMIT_KEY);
  return WORK_LIMITS.find((l) => l.label === saved) ?? DEFAULT_WORK_LIMIT;
}

/** What a run that is stopped from the page ended with. */
const STOPPED: RunOutcome = {
  status: "stopped",
  value: null,
  type: null,
  message: "stopped from the page",
  interrupts: null,
};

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
const initialNavState = initialNav(initial.entry);

class Playground {
  entry = $state<Entry>(initial.entry);
  source = $state(initial.source);
  /** Raw, not deeply reactive: each run replaces the whole report, and
   *  proxying every node of a large one made each keystroke slow. */
  report = $state.raw<Report | null>(null);
  /** Unified problems across lexer, parser, HIR, AIR, MIR and bytecode. */
  problems = $derived(collectProblems(this.report));
  problemCounts = $derived(countBySeverity(this.problems));
  millis = $state(0);
  error = $state<PlaygroundError | null>(null);
  /** The last time the Run button ran the source, or the run going on;
   *  runs happen only when asked, since a program may take a while. */
  lastRun = $state.raw<LastRun | null>(null);
  /** The most work a run may do. */
  workLimit = $state.raw<WorkLimit>(initialWorkLimit());
  /** A run is going on, on the worker. */
  running = $derived(this.lastRun !== null && this.lastRun.outcome === null);
  /** True only once a run has lasted longer than `RUNNING_INDICATOR_DELAY_MS`,
   *  avoiding flicker on sub-150ms runs. */
  runningSlow = $state(false);
  /** The output pane shown on the right. */
  tab = $state<OutputTab>(initialNavState.tab);
  /** The compiler stage shown inside the Pipeline pane. */
  stage = $state<PipelineStage>(initialNavState.stage);
  /** Optional stage filter in the Problems pane. */
  problemStageFilter = $state<ProblemStage | null>(null);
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
  /** Where runs happen, made on the first one and after a stop. */
  private worker: Worker | null = null;
  /** Text printed since the last frame: the worker sends each piece as it
   *  is printed, and they are shown together, once a frame. */
  private printedPending = "";
  private printedFrame = 0;
  private runningTimer: ReturnType<typeof setTimeout> | undefined;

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

  setStage(stage: PipelineStage) {
    this.stage = stage;
    writeStorage(STAGE_KEY, stage, "session");
  }

  openProblems(stage: ProblemStage | null = null) {
    this.problemStageFilter = stage;
    this.setTab("problems");
  }

  openPipeline(stage: PipelineStage) {
    this.setStage(stage);
    this.setTab("pipeline");
  }

  runAndShow() {
    if (this.entry !== "file") return;
    this.setTab("run");
    this.runMain();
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

  /** Runs `main` from the source, parsed as a whole file, on the worker.
   *  A run already going on is stopped first. */
  runMain() {
    this.stopRun();
    this.printedPending = "";
    const source = this.source;
    try {
      this.worker ??= this.makeWorker();
      this.lastRun = {
        outcome: null,
        millis: 0,
        source,
        printed: "",
        cut: false,
        started: performance.now(),
      };
      this.clearRunningTimer();
      this.runningTimer = setTimeout(() => {
        if (this.running) this.runningSlow = true;
      }, RUNNING_INDICATOR_DELAY_MS);
      this.worker.postMessage({ source, work: this.workLimit.work } satisfies RunRequest);
    } catch (cause) {
      this.clearRunningTimer();
      this.error = { kind: "run", cause };
    }
  }

  private clearRunningTimer() {
    clearTimeout(this.runningTimer);
    this.runningTimer = undefined;
    this.runningSlow = false;
  }

  setWorkLimit(limit: WorkLimit) {
    this.workLimit = limit;
    writeStorage(WORK_LIMIT_KEY, limit.label);
  }

  clearRun() {
    if (!this.running) this.lastRun = null;
  }

  /** Ends the run going on, if any: the worker is dropped with it, and a
   *  new one made for the next run. */
  stopRun() {
    this.clearRunningTimer();
    const run = this.showPrinted();
    if (!run || run.outcome) return;
    this.worker?.terminate();
    this.worker = null;
    this.lastRun = { ...run, outcome: STOPPED, millis: performance.now() - run.started };
  }

  /** Adds the text printed since the last frame to the run, and gives it. */
  private showPrinted(): LastRun | null {
    cancelAnimationFrame(this.printedFrame);
    this.printedFrame = 0;
    const run = this.lastRun;
    if (run && !run.outcome && this.printedPending !== "") {
      this.lastRun = { ...run, printed: run.printed + this.printedPending };
    }
    this.printedPending = "";
    return this.lastRun;
  }

  private makeWorker(): Worker {
    const worker = new Worker(new URL("./run.worker.ts", import.meta.url), { type: "module" });
    worker.onmessage = (event: MessageEvent<RunMessage>) => this.receive(event.data);
    worker.onerror = (event) => {
      this.error = { kind: "run", cause: event.message };
      this.stopRun();
    };
    return worker;
  }

  /** What the worker says about the run going on. */
  private receive(message: RunMessage) {
    if (message.kind === "printed") {
      this.printedPending += message.text;
      this.printedFrame ||= requestAnimationFrame(() => this.showPrinted());
      return;
    }
    const run = this.showPrinted();
    if (!run || run.outcome) return;
    this.clearRunningTimer();
    switch (message.kind) {
      case "done":
        this.lastRun = {
          ...run,
          outcome: message.outcome,
          millis: message.millis,
          cut: message.cut,
        };
        if (this.error?.kind === "run") this.error = null;
        break;
      case "failed":
        this.error = { kind: "run", cause: message.message };
        this.lastRun = {
          ...run,
          outcome: { ...STOPPED, message: message.message },
          millis: performance.now() - run.started,
        };
        break;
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
  loadExample(source: string, tab: OutputTab, stage?: PipelineStage) {
    this.entry = "file";
    writeStorage(ENTRY_KEY, "file");
    this.replaceEditorText(source);
    if (stage) this.setStage(stage);
    if (tab === "problems") this.problemStageFilter = null;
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
