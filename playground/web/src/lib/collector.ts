// Turns what the collector does during a run into what the Run pane shows:
// totals, a row for each cycle and points for the chart. A stressed run has
// millions of pauses, so the rows and points are bounded.

/** How many cycles the log keeps: the first ones. */
const MAX_ROWS = 1000;

/** How many points the chart keeps before it pairs them up. */
const MAX_POINTS = 400;

export interface GcCycle {
  cycle: number;
  /** When it ended, in ms from the start of the run. */
  at: number;
  pauses: number;
  /** The time all its pauses took, and the longest one, in ms. */
  paused: number;
  longest: number;
  /** Bytes of `gc` blocks it kept and freed. */
  kept: number;
  freed: number;
}

/** One cycle, or several once there are many: the most `gc` memory in use
 *  before a sweep and the least after one. */
export interface GcPoint {
  at: number;
  before: number;
  after: number;
}

export interface GcSummary {
  cycles: number;
  pauses: number;
  paused: number;
  longest: number;
  /** The most `gc` memory in use as a cycle ended. */
  peak: number;
  freed: number;
  /** What the heap's pages took as the last cycle ended. */
  reserved: number;
  rows: GcCycle[];
  points: GcPoint[];
}

export class GcRecorder {
  private cycles = 0;
  private pauses = 0;
  private paused = 0;
  private longest = 0;
  private peak = 0;
  private freed = 0;
  private reserved = 0;
  private rows: GcCycle[] = [];
  private points: GcPoint[] = [];
  /** How many cycles make a point, and the point being made. */
  private stride = 1;
  private bucket: GcPoint | null = null;
  private bucketed = 0;
  /** The pauses since the last cycle ended. */
  private cyclePauses = 0;
  private cyclePaused = 0;
  private cycleLongest = 0;
  /** When the part of the pause being timed began. */
  private pausedAt = 0;
  /** A cycle ended in the pause under way, which was timed then. */
  private swept = false;

  pause(now: number) {
    this.pausedAt = now;
    this.swept = false;
  }

  /** A cycle ended at `now`, in the pause under way. */
  sweep(now: number, kept: number, freed: number, reserved: number) {
    this.time(now);
    this.swept = true;
    this.cycles++;
    this.freed += freed;
    this.reserved = reserved;
    this.peak = Math.max(this.peak, kept + freed);
    if (this.rows.length < MAX_ROWS) {
      this.rows.push({
        cycle: this.cycles,
        at: now,
        pauses: this.cyclePauses,
        paused: this.cyclePaused,
        longest: this.cycleLongest,
        kept,
        freed,
      });
    }
    this.cyclePauses = 0;
    this.cyclePaused = 0;
    this.cycleLongest = 0;
    this.plot({ at: now, before: kept + freed, after: kept });
  }

  resume(now: number) {
    if (!this.swept) this.time(now);
  }

  summary(): GcSummary {
    return {
      cycles: this.cycles,
      pauses: this.pauses,
      paused: this.paused,
      longest: this.longest,
      peak: this.peak,
      freed: this.freed,
      reserved: this.reserved,
      rows: this.rows,
      points: this.bucket ? [...this.points, this.bucket] : this.points,
    };
  }

  private time(now: number) {
    const pause = now - this.pausedAt;
    this.pausedAt = now;
    this.pauses++;
    this.paused += pause;
    this.longest = Math.max(this.longest, pause);
    this.cyclePauses++;
    this.cyclePaused += pause;
    this.cycleLongest = Math.max(this.cycleLongest, pause);
  }

  private plot(point: GcPoint) {
    this.bucket = this.bucket ? merge(this.bucket, point) : point;
    if (++this.bucketed < this.stride) return;
    this.points.push(this.bucket);
    this.bucket = null;
    this.bucketed = 0;
    if (this.points.length < MAX_POINTS) return;
    const halved: GcPoint[] = [];
    for (let i = 0; i + 1 < this.points.length; i += 2) {
      halved.push(merge(this.points[i], this.points[i + 1]));
    }
    this.points = halved;
    this.stride *= 2;
  }
}

function merge(a: GcPoint, b: GcPoint): GcPoint {
  return { at: a.at, before: Math.max(a.before, b.before), after: Math.min(a.after, b.after) };
}
