// What a run may use besides work: its heap and stacks, and how often the
// collector runs.

const KIB = 1024;
const MIB = 1024 * KIB;

/** The smallest and largest size that can be typed: less than a kibibyte
 *  runs nothing, and more than a gibibyte is near what WebAssembly's memory
 *  can grow to. */
const MIN_SIZE = KIB;
const MAX_SIZE = 1024 * MIB;

export type SizeKey = "heap" | "stack" | "area";

export interface SizeLimit {
  key: SizeKey;
  title: string;
  /** How the menu's trigger names it. */
  short: string;
  /** In bytes, smallest first. */
  presets: readonly number[];
  fallback: number;
}

export const SIZE_LIMITS: readonly SizeLimit[] = [
  {
    key: "heap",
    title: "Heap limit",
    short: "heap",
    presets: [MIB, 16 * MIB, 64 * MIB, 256 * MIB],
    fallback: 64 * MIB,
  },
  {
    key: "stack",
    title: "Stack limit",
    short: "stack",
    presets: [64 * KIB, MIB, 8 * MIB, 64 * MIB],
    fallback: 8 * MIB,
  },
  {
    key: "area",
    title: "Frame area limit",
    short: "frame area",
    presets: [64 * KIB, MIB, 8 * MIB, 64 * MIB],
    fallback: 8 * MIB,
  },
];

/** `code` is what the module's `run` takes. */
export const GC_STRESS = [
  { value: "off", label: "Off", code: 0, hint: "When due" },
  { value: "full", label: "Full", code: 1, hint: "Every allocation" },
  { value: "incremental", label: "Incremental", code: 2, hint: "Always marking" },
] as const;

export type GcStress = (typeof GC_STRESS)[number]["value"];

export type RunLimits = Record<SizeKey, number> & { stress: GcStress };

export function defaultLimits(): RunLimits {
  const limits = { stress: "off" } as RunLimits;
  for (const { key, fallback } of SIZE_LIMITS) limits[key] = fallback;
  return limits;
}

const inRange = (bytes: number) =>
  Number.isSafeInteger(bytes) && bytes >= MIN_SIZE && bytes <= MAX_SIZE;

/** Parses a size such as `512K`, `64 MiB` or `1G`, in binary units; a bare
 *  number is bytes. */
export function parseSize(raw: string): number | null {
  const match = /^(\d+(?:\.\d+)?)\s*(?:([kmg])(?:i?b)?|b)?$/i.exec(raw.trim());
  if (!match) return null;
  const unit = match[2]?.toLowerCase();
  const scale = unit === "k" ? KIB : unit === "m" ? MIB : unit === "g" ? 1024 * MIB : 1;
  const bytes = Math.round(Number(match[1]) * scale);
  return inRange(bytes) ? bytes : null;
}

/** `64 KiB`, `1.5 MiB`, `1 GiB`. */
export function formatSize(bytes: number): string {
  const units = [
    [1024 * MIB, "GiB"],
    [MIB, "MiB"],
    [KIB, "KiB"],
  ] as const;
  for (const [scale, unit] of units) {
    if (bytes >= scale) return `${Number((bytes / scale).toFixed(2))} ${unit}`;
  }
  return `${bytes} B`;
}

/** The limits saved as `text`, with the default in place of any that is
 *  missing or out of range. */
export function readLimits(text: string | null): RunLimits {
  const limits = defaultLimits();
  if (text === null) return limits;
  let saved: unknown;
  try {
    saved = JSON.parse(text);
  } catch {
    return limits;
  }
  if (typeof saved !== "object" || saved === null) return limits;
  const record = saved as Record<string, unknown>;
  for (const { key } of SIZE_LIMITS) {
    const bytes = record[key];
    if (typeof bytes === "number" && inRange(bytes)) limits[key] = bytes;
  }
  const stress = GC_STRESS.find((s) => s.value === record.stress);
  if (stress) limits.stress = stress.value;
  return limits;
}
