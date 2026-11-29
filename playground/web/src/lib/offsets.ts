// The report uses byte offsets into UTF-8; the editor uses UTF-16 offsets.

/** Maps byte offsets to UTF-16 offsets, and positions to lines and columns. */
export class SourceMap {
  /** `toUtf16[byte]` is the UTF-16 offset of that byte's character. */
  private readonly toUtf16: Uint32Array;
  /** UTF-16 offset of each line start. */
  private readonly lineStarts: number[];

  constructor(readonly text: string) {
    const utf8Len = new TextEncoder().encode(text).length;
    this.toUtf16 = new Uint32Array(utf8Len + 1);
    this.lineStarts = [0];
    let byte = 0;
    let i = 0;
    while (i < text.length) {
      const cp = text.codePointAt(i)!;
      const bytes = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
      for (let k = 0; k < bytes; k++) this.toUtf16[byte + k] = i;
      byte += bytes;
      if (cp === 0x0a) this.lineStarts.push(i + 1);
      i += cp > 0xffff ? 2 : 1;
    }
    this.toUtf16[byte] = text.length;
  }

  /** UTF-16 offset of a byte offset (clamped to the text). */
  utf16(byte: number): number {
    return this.toUtf16[Math.min(Math.max(byte, 0), this.toUtf16.length - 1)];
  }

  /** 1-based line and column (in UTF-16 units) of a byte offset. */
  lineCol(byte: number): { line: number; col: number } {
    const pos = this.utf16(byte);
    let lo = 0;
    let hi = this.lineStarts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.lineStarts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return { line: lo + 1, col: pos - this.lineStarts[lo] + 1 };
  }

  /** The text of a 1-based line, without its line break. */
  lineText(line: number): string {
    const start = this.lineStarts[line - 1] ?? this.text.length;
    const next = this.lineStarts[line];
    const end = next === undefined ? this.text.length : next - 1;
    return this.text.slice(start, end).replace(/\r$/, "");
  }

  /** The text of a byte range. */
  slice(start: number, end: number): string {
    return this.text.slice(this.utf16(start), this.utf16(end));
  }
}

/** A byte range in the source, for hover and selection. */
export interface ByteRange {
  start: number;
  end: number;
}
