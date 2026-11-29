// Arrow keys for the rows of an output pane. The pane itself is the one tab
// stop; its rows have `tabindex="-1"` and `data-row`, and the arrow keys move
// focus between them. Each row handles Enter itself.

const ROW = "[data-row]";

export function rowKeys(pane: HTMLElement) {
  function onKeydown(e: KeyboardEvent) {
    const rows = Array.from(pane.querySelectorAll<HTMLElement>(ROW));
    if (rows.length === 0) return;
    const at = rows.indexOf(document.activeElement as HTMLElement);
    const last = rows.length - 1;
    let next: number;
    switch (e.key) {
      case "ArrowDown":
        next = Math.min(at + 1, last);
        break;
      case "ArrowUp":
        next = at < 0 ? 0 : Math.max(at - 1, 0);
        break;
      case "Home":
        next = 0;
        break;
      case "End":
        next = last;
        break;
      default:
        return;
    }
    e.preventDefault();
    rows[next].focus();
  }
  pane.addEventListener("keydown", onKeydown);
  return {
    destroy: () => pane.removeEventListener("keydown", onKeydown),
  };
}

/** Keeps the row marked as current in view, for example the token under the
 *  editor's cursor. */
export function keepInView(el: HTMLElement, active: boolean) {
  if (active) el.scrollIntoView({ block: "nearest" });
  return {
    update(next: boolean) {
      if (next) el.scrollIntoView({ block: "nearest" });
    },
  };
}
