/**
 * The browser-chrome color is defined once: the `--surface` custom property in
 * `src/app.css`. `html` and `body` paint it, and this module reads it back for
 * the `theme-color` meta tag that tints Safari's toolbar. Nothing else states
 * the color, so changing the theme in app.css updates every place.
 */

const SOURCE_VAR = "--surface";

/** Resolve the current page color to a `#rrggbb` string, respecting the active `.dark` class. */
function resolvePageColor(): string | null {
  const raw = getComputedStyle(document.documentElement).getPropertyValue(SOURCE_VAR).trim();
  if (!raw) return null;

  // Paint onto a 1x1 canvas and read the pixel back. This turns any CSS color
  // (oklch included) into sRGB hex, which every browser accepts for theme-color.
  const canvas = document.createElement("canvas");
  canvas.width = 1;
  canvas.height = 1;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) return null;
  ctx.fillStyle = "#000";
  ctx.fillStyle = raw;
  if (ctx.fillStyle === "#000000" && raw !== "#000" && raw !== "#000000") {
    // The browser rejected the value; keep the existing tint rather than guess.
    return null;
  }
  ctx.fillRect(0, 0, 1, 1);
  const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data;
  const hex = (n: number) => n.toString(16).padStart(2, "0");
  return `#${hex(r)}${hex(g)}${hex(b)}`;
}

/** Point `meta[name="theme-color"]` at the current page color. Call after the theme class changes. */
export function syncThemeColor(): void {
  const color = resolvePageColor();
  if (!color) return;
  let meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "theme-color";
    document.head.append(meta);
  }
  meta.content = color;
}
