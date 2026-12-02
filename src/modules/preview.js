// Right-top Preview Stage (Image, paused-at-frame-1 Video player, Audio player, 3D card) + Fullscreen Lightbox with Zoom/Pan.

import { attachPenTap, clear, copyToClipboard, h } from "./dom.js";
import { fmtBytes, fmtDuration } from "./format.js";
import { mediaUrl, openExternal, revealInExplorer } from "./ipc.js";
import { showToast } from "./modal.js";

export function createPreview(rootEl, { callbacks }) {
  let currentEntry = null;
  let currentMeta = null;
  let currentSelection = [];
  let activeMediaEl = null; // <video> or <audio> for Spacebar play/pause
  let lightboxOpen = false;

  function render() {
    clear(rootEl);
    activeMediaEl = null;

    // Multi-select batch strip when >1 file selected
    if (currentSelection.length > 1) {
      rootEl.appendChild(
        h(
          "div",
          { class: "batch-bar" },
          h("strong", {}, `${currentSelection.length} files selected`),
          h(
            "button",
            {
              class: "btn btn-sm btn-primary",
              type: "button",
              onclick: () => callbacks.onJumpToEditTab?.(),
            },
            "Batch Clean…",
          ),
          h(
            "button",
            {
              class: "btn btn-sm",
              type: "button",
              onclick: () => callbacks.onExportBatch?.("json", currentSelection),
            },
            "Export JSON",
          ),
          h(
            "button",
            {
              class: "btn btn-sm",
              type: "button",
              onclick: () => callbacks.onExportBatch?.("csv", currentSelection),
            },
            "Export CSV",
          ),
          h(
            "button",
            {
              class: "btn btn-sm",
              type: "button",
              onclick: () => callbacks.onMoveSelected?.(),
            },
            "Move…",
          ),
          h(
            "button",
            {
              class: "btn btn-sm btn-danger",
              type: "button",
              onclick: () => callbacks.onTrashSelected?.(),
            },
            "Trash",
          ),
        ),
      );
    }

    if (!currentEntry) {
      rootEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "🔎"),
          h("div", { class: "empty-title" }, "No file selected"),
          h("div", {}, "Click any thumbnail on the left or press ↑ / ↓ to inspect its preview and metadata."),
        ),
      );
      return;
    }

    const tech = currentMeta?.technical;
    const dimsStr = tech?.width && tech?.height ? `${tech.width}×${tech.height}` : "";
    const durStr = fmtDuration(tech?.durationSecs);
    const infoBits = [
      currentEntry.ext.toUpperCase(),
      dimsStr,
      durStr,
      fmtBytes(currentEntry.size),
    ]
      .filter(Boolean)
      .join(" · ");

    const hasPrompt = Boolean(currentMeta?.ai?.prompt);

    const header = h(
      "div",
      { class: "preview-header" },
      h(
        "div",
        { class: "preview-title-wrap" },
        h("div", { class: "preview-filename", title: currentEntry.path }, currentEntry.name),
        h("div", { class: "preview-dims" }, infoBits),
      ),
      h(
        "div",
        { class: "preview-actions" },
        hasPrompt
          ? h(
              "button",
              {
                class: "btn btn-sm btn-primary",
                type: "button",
                title: "Copy extracted prompt (Ctrl+C)",
                onclick: async () => {
                  await copyToClipboard(currentMeta.ai.prompt);
                  showToast("Prompt copied to clipboard", "ok");
                },
              },
              "Copy Prompt",
            )
          : null,
        currentEntry.kind === "image" || currentEntry.kind === "video"
          ? h(
              "button",
              {
                class: "btn btn-sm",
                type: "button",
                title: "Open Fullscreen Lightbox (Enter / Double-click)",
                onclick: () => openLightbox(),
              },
              "⛶",
            )
          : null,
        h(
          "button",
          {
            class: "btn btn-sm",
            type: "button",
            title: "Reveal in Explorer",
            onclick: () => revealInExplorer(currentEntry.path),
          },
          "📂",
        ),
        h(
          "button",
          {
            class: "btn btn-sm",
            type: "button",
            title: "Rename (F2)",
            onclick: () => callbacks.onRenameSelected?.(),
          },
          "✎",
        ),
        h(
          "button",
          {
            class: "btn btn-sm btn-danger",
            type: "button",
            title: "Move to Recycle Bin (Del)",
            onclick: () => callbacks.onTrashSelected?.(),
          },
          "🗑",
        ),
      ),
    );

    const stage = h("div", {
      class: `preview-stage${tech?.hasAlpha || currentEntry.ext === "png" || currentEntry.ext === "webp" || currentEntry.ext === "svg" ? " alpha-bg" : ""}`,
    });

    if (currentEntry.kind === "image") {
      const src = mediaUrl("preview", {
        path: currentEntry.path,
        mtime: currentEntry.modified || 0,
        w: 1600,
      });
      const img = h("img", {
        class: "preview-media-img",
        src,
        alt: currentEntry.name,
        draggable: "false",
        title: "Double-tap for Fullscreen Lightbox with Zoom/Pan",
      });
      attachPenTap(img, {
        group: "preview",
        key: currentEntry.path,
        onDoubleTap: () => openLightbox(),
      });
      stage.appendChild(img);
    } else if (currentEntry.kind === "video") {
      const poster = mediaUrl("thumb", {
        path: currentEntry.path,
        mtime: currentEntry.modified || 0,
        w: 960,
      });
      const playable = tech ? tech.webviewPlayable !== false : true;
      const wrap = h("div", { class: "preview-video-wrap" });

      if (playable) {
        const video = h("video", {
          class: "preview-media-video",
          src: mediaUrl("file", { path: currentEntry.path, mtime: currentEntry.modified || 0 }),
          poster,
          controls: true,
          preload: "metadata",
          ondblclick: () => openLightbox(),
        });
        video.addEventListener("error", () => {
          // Graceful fallback to FFmpeg first-frame preview if codec (e.g. ProRes/HEVC) isn't decoded by WebView2
          clear(wrap);
          renderVideoFallback(wrap, poster);
        });
        activeMediaEl = video;
        wrap.appendChild(video);
      } else {
        renderVideoFallback(wrap, poster);
      }
      stage.appendChild(wrap);
    } else if (currentEntry.kind === "audio") {
      const audio = h("audio", {
        src: mediaUrl("file", { path: currentEntry.path, mtime: currentEntry.modified || 0 }),
        controls: true,
        preload: "metadata",
      });
      activeMediaEl = audio;
      stage.appendChild(
        h(
          "div",
          { class: "preview-audio-card" },
          h("div", { style: { fontSize: "28px" } }, "🎵"),
          h("div", { style: { fontWeight: "600", textAlign: "center", wordBreak: "break-word" } }, currentEntry.name),
          audio,
        ),
      );
    } else if (currentEntry.kind === "model3d") {
      const summary = currentMeta?.glbSummary || {};
      const rows = Object.entries(summary).slice(0, 6);
      stage.appendChild(
        h(
          "div",
          { class: "preview-3d-card" },
          h("div", { style: { fontSize: "30px" } }, "🧊"),
          h("div", { style: { fontWeight: "700" } }, currentEntry.name),
          rows.length
            ? h(
                "div",
                { class: "kv-grid", style: { width: "100%" } },
                ...rows.map(([k, v]) =>
                  h(
                    "div",
                    { class: "kv-tile" },
                    h("div", { class: "kv-k" }, k),
                    h("div", { class: "kv-v" }, v),
                  ),
                ),
              )
            : h("div", { style: { color: "var(--muted)" } }, "3D glTF / GLB asset — inspect full JSON in All & Raw tab"),
        ),
      );
    }

    rootEl.append(header, stage);
  }

  function renderVideoFallback(wrap, poster) {
    const img = h("img", {
      class: "preview-media-img",
      src: poster,
      alt: currentEntry.name,
      draggable: "false",
    });
    attachPenTap(img, {
      group: "preview",
      key: currentEntry.path,
      onDoubleTap: () => openLightbox(),
    });
    const note = h(
      "div",
      { class: "preview-fallback-note" },
      h("span", {}, "FFmpeg frame preview (pro/unplayable WebView codec)"),
      h(
        "button",
        {
          class: "btn btn-sm btn-primary",
          type: "button",
          onclick: () => openExternal(currentEntry.path),
        },
        "Play External",
      ),
    );
    wrap.append(img, note);
  }

  // ── Fullscreen Lightbox (with smooth zoom & drag-pan for images) ──
  function openLightbox() {
    if (!currentEntry || (currentEntry.kind !== "image" && currentEntry.kind !== "video")) return;
    if (activeMediaEl && !activeMediaEl.paused) {
      activeMediaEl.pause();
    }
    const lbRoot = document.getElementById("lightbox-root");
    clear(lbRoot);
    lightboxOpen = true;

    let zoom = 1;
    let panX = 0;
    let panY = 0;
    let dragging = false;
    let startX = 0;
    let startY = 0;

    const zoomBadge = h("span", { class: "preview-dims", style: { color: "#cbd5e1" } }, "100%");

    const close = () => {
      lightboxOpen = false;
      document.removeEventListener("keydown", onKey);
      clear(lbRoot);
    };

    const onKey = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        close();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        callbacks.onStepSelection?.(-1);
        setTimeout(() => {
          if (lightboxOpen) openLightbox();
        }, 40);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        callbacks.onStepSelection?.(1);
        setTimeout(() => {
          if (lightboxOpen) openLightbox();
        }, 40);
      }
    };
    document.addEventListener("keydown", onKey);

    const stage = h("div", { class: "lightbox-stage" });

    if (currentEntry.kind === "image") {
      const img = h("img", {
        class: "lightbox-img",
        src: mediaUrl("preview", {
          path: currentEntry.path,
          mtime: currentEntry.modified || 0,
          w: 2400,
        }),
        alt: currentEntry.name,
        draggable: "false",
      });
      const applyTransform = () => {
        img.style.transform = `translate(${panX}px, ${panY}px) scale(${zoom})`;
        zoomBadge.textContent = `${Math.round(zoom * 100)}%`;
      };
      stage.addEventListener(
        "wheel",
        (e) => {
          e.preventDefault();
          const factor = e.deltaY < 0 ? 1.16 : 0.86;
          zoom = Math.max(0.25, Math.min(12, zoom * factor));
          if (zoom <= 1.01) {
            panX = 0;
            panY = 0;
          }
          applyTransform();
        },
        { passive: false },
      );
      img.addEventListener("pointerdown", (e) => {
        dragging = true;
        startX = e.clientX - panX;
        startY = e.clientY - panY;
        img.classList.add("panning");
        img.setPointerCapture(e.pointerId);
      });
      img.addEventListener("pointermove", (e) => {
        if (!dragging) return;
        panX = e.clientX - startX;
        panY = e.clientY - startY;
        applyTransform();
      });
      img.addEventListener("pointerup", () => {
        dragging = false;
        img.classList.remove("panning");
      });
      attachPenTap(img, {
        group: "lightbox",
        key: currentEntry.path,
        onDoubleTap: () => {
          zoom = zoom > 1.2 ? 1 : 2.5;
          panX = 0;
          panY = 0;
          applyTransform();
        },
      });
      stage.appendChild(img);
    } else {
      const poster = mediaUrl("thumb", {
        path: currentEntry.path,
        mtime: currentEntry.modified || 0,
        w: 1280,
      });
      const vid = h("video", {
        class: "lightbox-video",
        src: mediaUrl("file", { path: currentEntry.path, mtime: currentEntry.modified || 0 }),
        poster,
        controls: true,
        preload: "auto",
      });
      stage.appendChild(vid);
      vid.play().catch(() => {});
    }

    const bar = h(
      "div",
      { class: "lightbox-bar" },
      h(
        "div",
        { style: { display: "flex", alignItems: "center", gap: "10px", minWidth: "0" } },
        h("strong", { style: { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" } }, currentEntry.name),
        currentEntry.kind === "image" ? zoomBadge : null,
      ),
      h(
        "div",
        { style: { display: "flex", gap: "6px" } },
        currentEntry.kind === "image"
          ? h("span", { style: { fontSize: "11.5px", color: "#94a3b8", alignSelf: "center" } }, "Scroll to zoom · Drag to pan · ←/→ switch")
          : h("span", { style: { fontSize: "11.5px", color: "#94a3b8", alignSelf: "center" } }, "←/→ switch · Esc close"),
        h("button", { class: "btn btn-sm", type: "button", onclick: close }, "Close (Esc)"),
      ),
    );

    lbRoot.appendChild(
      h(
        "div",
        {
          class: "lightbox-backdrop",
          onclick: (e) => {
            if (e.target === stage) close();
          },
        },
        bar,
        stage,
      ),
    );
  }

  return {
    update(entry, meta, selectionList) {
      currentEntry = entry;
      currentMeta = meta;
      currentSelection = selectionList || (entry ? [entry] : []);
      render();
    },
    togglePlayPause() {
      if (!activeMediaEl) return false;
      if (activeMediaEl.paused) {
        activeMediaEl.play().catch(() => {});
      } else {
        activeMediaEl.pause();
      }
      return true;
    },
    openLightbox,
    isLightboxOpen: () => lightboxOpen,
    closeLightbox: () => {
      if (!lightboxOpen) return false;
      lightboxOpen = false;
      clear(document.getElementById("lightbox-root"));
      return true;
    },
  };
}
