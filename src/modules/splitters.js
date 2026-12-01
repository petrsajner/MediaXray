// Smooth pointer-capture splitters (vertical column resize, tree height, right preview height).

export function wireHorizontalSplitter(splitterEl, { onDrag, onEnd }) {
  splitterEl.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    splitterEl.classList.add("dragging");
    splitterEl.setPointerCapture(e.pointerId);

    const onMove = (ev) => onDrag(ev);
    const onUp = (ev) => {
      splitterEl.classList.remove("dragging");
      try {
        splitterEl.releasePointerCapture(ev.pointerId);
      } catch {}
      splitterEl.removeEventListener("pointermove", onMove);
      splitterEl.removeEventListener("pointerup", onUp);
      splitterEl.removeEventListener("pointercancel", onUp);
      onEnd?.();
    };
    splitterEl.addEventListener("pointermove", onMove);
    splitterEl.addEventListener("pointerup", onUp);
    splitterEl.addEventListener("pointercancel", onUp);
  });
}

export function initMainSplitters({ state, onPersist }) {
  const workspace = document.getElementById("workspace");
  const splitCols = document.getElementById("split-cols");
  const colRight = document.getElementById("col-right");
  const splitRight = document.getElementById("split-right");

  const apply = () => {
    document.documentElement.style.setProperty("--col-left", `${state.colLeftPct}%`);
    document.documentElement.style.setProperty("--tree-h", `${state.treeHeightPx}px`);
    document.documentElement.style.setProperty("--preview-h", `${state.previewHeightPct}%`);
  };
  apply();

  wireHorizontalSplitter(splitCols, {
    onDrag: (ev) => {
      const rect = workspace.getBoundingClientRect();
      const pct = ((ev.clientX - rect.left) / rect.width) * 100;
      state.colLeftPct = Math.max(24, Math.min(72, pct));
      document.documentElement.style.setProperty("--col-left", `${state.colLeftPct}%`);
    },
    onEnd: onPersist,
  });

  wireHorizontalSplitter(splitRight, {
    onDrag: (ev) => {
      const rect = colRight.getBoundingClientRect();
      const pct = ((ev.clientY - rect.top) / rect.height) * 100;
      state.previewHeightPct = Math.max(18, Math.min(72, pct));
      document.documentElement.style.setProperty("--preview-h", `${state.previewHeightPct}%`);
    },
    onEnd: onPersist,
  });
}
