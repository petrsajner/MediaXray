// Right-top Preview Stage (Image, paused-at-frame-1 Video player + ProRes/pro-codec proxy playback, Audio player, 3D card)
// + Fullscreen Lightbox with Zoom/Pan and in-app ProRes playback.

import { attachPenTap, clear, copyToClipboard, h } from "./dom.js";
import { fmtBytes, fmtDuration } from "./format.js";
import { invoke, mediaUrl, openExternal, revealInExplorer } from "./ipc.js";
import { showToast } from "./modal.js";

export function createPreview(rootEl, { callbacks }) {
  let currentEntry = null;
  let currentMeta = null;
  let currentSelection = [];
  let activeMediaEl = null; // <video> or <audio> for Spacebar play/pause
  let triggerProxyPlay = null; // Spacebar can also start ProRes proxy playback!
  let lightboxOpen = false;
  let lightboxCleanup = null;
  let stageGen = 0;

  // Keep header & stage separate so metadata arriving 15ms after selection updates the header WITHOUT resetting an active video!
  let lastStageKey = "";
  let batchBarHost = null;
  let headerHost = null;
  let stageHost = null;

  function ensureShell() {
    if (batchBarHost && headerHost && stageHost) return;
    clear(rootEl);
    batchBarHost = h("div", {});
    headerHost = h("div", {});
    stageHost = h("div", { class: "preview-stage" });
    rootEl.append(batchBarHost, headerHost, stageHost);
  }

  function renderBatchAndHeader() {
    clear(batchBarHost);
    clear(headerHost);

    if (currentSelection.length > 1) {
      batchBarHost.appendChild(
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

    if (!currentEntry) return;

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

    headerHost.appendChild(
      h(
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
                  title: "Open Fullscreen Lightbox (Enter / Double-tap)",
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
      ),
    );
  }

  function renderStage() {
    const myGen = ++stageGen;
    clear(stageHost);
    activeMediaEl = null;
    triggerProxyPlay = null;

    if (!currentEntry) {
      stageHost.className = "preview-stage";
      stageHost.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "🔎"),
          h("div", { class: "empty-title" }, "No file selected"),
          h("div", {}, "Tap any thumbnail on the left or press ↑ / ↓ to inspect its preview and metadata."),
        ),
      );
      return;
    }

    const tech = currentMeta?.technical;
    const isAlpha =
      tech?.hasAlpha ||
      currentEntry.ext === "png" ||
      currentEntry.ext === "webp" ||
      currentEntry.ext === "svg";
    stageHost.className = `preview-stage${isAlpha ? " alpha-bg" : ""}`;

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
      stageHost.appendChild(img);
    } else if (currentEntry.kind === "video") {
      const entry = currentEntry;
      const poster = mediaUrl("thumb", {
        path: entry.path,
        mtime: entry.modified || 0,
        w: 960,
      });
      const wrap = h("div", { class: "preview-video-wrap" });
      stageHost.appendChild(wrap);

      const playable = tech ? tech.webviewPlayable !== false : !["mkv", "avi"].includes(entry.ext);

      if (playable) {
        mountVideoPlayer(wrap, mediaUrl("file", { path: entry.path, mtime: entry.modified || 0 }), poster, {
          entry,
          isProxy: false,
          autoPlay: false,
          onError: () => {
            if (myGen !== stageGen) return;
            mountProVideoFallback(wrap, entry, poster, myGen);
          },
        });
      } else {
        mountProVideoFallback(wrap, entry, poster, myGen);
      }
    } else if (currentEntry.kind === "audio") {
      const audio = h("audio", {
        src: mediaUrl("file", { path: currentEntry.path, mtime: currentEntry.modified || 0 }),
        controls: true,
        preload: "metadata",
      });
      activeMediaEl = audio;
      stageHost.appendChild(
        h(
          "div",
          { class: "preview-audio-card" },
          h("div", { style: { fontSize: "28px" } }, "🎵"),
          h("div", { style: { fontWeight: "600", textAlign: "center", wordBreak: "break-word" } }, currentEntry.name),
          audio,
        ),
      );
    } else if (currentEntry.kind === "model3d") {
      render3dCard(stageHost);
    }
  }

  function render3dCard(target) {
    const summary = currentMeta?.glbSummary || {};
    const rows = Object.entries(summary).slice(0, 6);
    target.appendChild(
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

  function mountVideoPlayer(wrap, src, poster, { entry, isProxy, autoPlay, onError }) {
    clear(wrap);
    triggerProxyPlay = null;
    const video = h("video", {
      class: "preview-media-video",
      src,
      poster,
      controls: true,
      preload: autoPlay ? "auto" : "metadata",
    });
    if (onError) {
      video.addEventListener("error", onError);
    }
    attachPenTap(video, {
      group: "preview-vid",
      key: entry.path,
      onDoubleTap: () => openLightbox(),
    });
    activeMediaEl = video;
    wrap.appendChild(video);
    if (isProxy) {
      wrap.appendChild(
        h(
          "div",
          { class: "proxy-badge", title: "Playing via cached FFmpeg H.264 preview proxy (original file untouched)" },
          "Proxy Playback",
        ),
      );
    }
    if (autoPlay) {
      video.play().catch(() => {});
    }
  }

  async function mountProVideoFallback(wrap, entry, poster, myGen) {
    clear(wrap);
    activeMediaEl = null;

    // 1. Instant check: if playback proxy is already cached on disk, play natively immediately!
    try {
      const existing = await invoke("check_video_proxy", {
        path: entry.path,
        mtime: entry.modified || 0,
      });
      if (myGen !== stageGen) return;
      if (existing) {
        mountVideoPlayer(
          wrap,
          mediaUrl("file", { path: existing, mtime: entry.modified || 0 }),
          poster,
          { entry, isProxy: true, autoPlay: false },
        );
        return;
      }
    } catch {
      // fall through to poster + Play button
    }

    // 2. Show crisp first-frame poster + centered Play button (zero stutter while arrow-keying!)
    const img = h("img", {
      class: "preview-media-img",
      src: poster,
      alt: entry.name,
      draggable: "false",
    });
    attachPenTap(img, {
      group: "preview",
      key: entry.path,
      onDoubleTap: () => openLightbox(),
    });

    const codecHint = currentMeta?.technical?.videoCodec || entry.ext.toUpperCase();
    const shortCodec = codecHint.toLowerCase().includes("prores")
      ? "ProRes"
      : codecHint.toLowerCase().includes("dnx")
        ? "DNxHR"
        : entry.ext.toUpperCase();

    let building = false;
    const playOverlayBtn = h(
      "button",
      {
        class: "pro-play-btn",
        type: "button",
        title: `Play ${shortCodec} inside MediaXray (Space)`,
        onclick: () => startProxyBuild(),
      },
      h("span", { class: "pro-play-icon" }, "▶"),
      h("span", {}, `Play ${shortCodec}`),
    );

    const startProxyBuild = async () => {
      if (building) return;
      building = true;
      playOverlayBtn.disabled = true;
      clear(playOverlayBtn);
      playOverlayBtn.append(h("span", {}, `Preparing ${shortCodec} playback…`));
      try {
        const proxyPath = await invoke("prepare_video_proxy", {
          path: entry.path,
          mtime: entry.modified || 0,
        });
        if (myGen !== stageGen) return;
        mountVideoPlayer(
          wrap,
          mediaUrl("file", { path: proxyPath, mtime: entry.modified || 0 }),
          poster,
          { entry, isProxy: true, autoPlay: true },
        );
      } catch (err) {
        if (myGen !== stageGen) return;
        building = false;
        playOverlayBtn.disabled = false;
        clear(playOverlayBtn);
        playOverlayBtn.append(h("span", { class: "pro-play-icon" }, "▶"), h("span", {}, `Retry ${shortCodec}`));
        showToast(String(err), "err", 5000);
      }
    };

    triggerProxyPlay = startProxyBuild;

    const note = h(
      "div",
      { class: "preview-fallback-note" },
      h("span", {}, `${shortCodec} · Press Space or click Play to preview in-app`),
      h(
        "button",
        {
          class: "btn btn-sm",
          type: "button",
          onclick: () => openExternal(entry.path),
        },
        "External",
      ),
    );
    wrap.append(img, playOverlayBtn, note);
  }

  function closeLightbox() {
    if (lightboxCleanup) {
      const fn = lightboxCleanup;
      lightboxCleanup = null;
      fn();
    }
    if (!lightboxOpen) return false;
    lightboxOpen = false;
    clear(document.getElementById("lightbox-root"));
    return true;
  }

  // ── Fullscreen Lightbox (with smooth zoom/pan + in-app ProRes proxy playback) ──
  function openLightbox() {
    if (!currentEntry || (currentEntry.kind !== "image" && currentEntry.kind !== "video")) return;
    if (activeMediaEl && !activeMediaEl.paused) {
      activeMediaEl.pause();
    }
    // Always detach any previous lightbox keydown listener before re-opening (prevents listener multiplication on arrow navigation)
    if (lightboxCleanup) {
      const fn = lightboxCleanup;
      lightboxCleanup = null;
      fn();
    }
    const lbRoot = document.getElementById("lightbox-root");
    clear(lbRoot);
    lightboxOpen = true;
    const entry = currentEntry;

    let zoom = 1;
    let panX = 0;
    let panY = 0;
    let dragging = false;
    let startX = 0;
    let startY = 0;
    let lightboxVideoEl = null;

    const zoomBadge = h("span", { class: "preview-dims", style: { color: "#cbd5e1" } }, "100%");

    const close = () => closeLightbox();

    const onKey = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        close();
      } else if (e.key === " " && lightboxVideoEl) {
        e.preventDefault();
        if (lightboxVideoEl.paused) lightboxVideoEl.play().catch(() => {});
        else lightboxVideoEl.pause();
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
    lightboxCleanup = () => {
      document.removeEventListener("keydown", onKey);
    };

    const stage = h("div", { class: "lightbox-stage" });

    if (entry.kind === "image") {
      const img = h("img", {
        class: "lightbox-img",
        src: mediaUrl("preview", {
          path: entry.path,
          mtime: entry.modified || 0,
          w: 2400,
        }),
        alt: entry.name,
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
        key: entry.path,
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
        path: entry.path,
        mtime: entry.modified || 0,
        w: 1280,
      });
      const playable = currentMeta?.technical ? currentMeta.technical.webviewPlayable !== false : !["mkv", "avi"].includes(entry.ext);

      const loadLightboxProxy = async () => {
        clear(stage);
        stage.appendChild(
          h("div", { style: { color: "#e2e8f0", fontSize: "13px" } }, "Preparing ProRes / proxy playback…"),
        );
        try {
          const proxyPath = await invoke("prepare_video_proxy", {
            path: entry.path,
            mtime: entry.modified || 0,
          });
          if (!lightboxOpen || currentEntry?.path !== entry.path) return;
          clear(stage);
          const v = h("video", {
            class: "lightbox-video",
            src: mediaUrl("file", { path: proxyPath, mtime: entry.modified || 0 }),
            poster,
            controls: true,
            preload: "auto",
          });
          lightboxVideoEl = v;
          stage.appendChild(v);
          v.play().catch(() => {});
        } catch (err) {
          if (!lightboxOpen) return;
          clear(stage);
          stage.appendChild(h("div", { style: { color: "#ff9a9a" } }, String(err)));
        }
      };

      if (playable) {
        const vid = h("video", {
          class: "lightbox-video",
          src: mediaUrl("file", { path: entry.path, mtime: entry.modified || 0 }),
          poster,
          controls: true,
          preload: "auto",
        });
        lightboxVideoEl = vid;
        vid.addEventListener("error", () => loadLightboxProxy());
        stage.appendChild(vid);
        vid.play().catch(() => {});
      } else {
        loadLightboxProxy();
      }
    }

    const bar = h(
      "div",
      { class: "lightbox-bar" },
      h(
        "div",
        { style: { display: "flex", alignItems: "center", gap: "10px", minWidth: "0" } },
        h("strong", { style: { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" } }, entry.name),
        entry.kind === "image" ? zoomBadge : null,
      ),
      h(
        "div",
        { style: { display: "flex", gap: "6px" } },
        entry.kind === "image"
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
      ensureShell();
      const prevEntryPath = currentEntry?.path || null;
      const prevPlayable = currentMeta?.technical?.webviewPlayable;
      currentEntry = entry;
      currentMeta = meta;
      currentSelection = selectionList || (entry ? [entry] : []);

      renderBatchAndHeader();

      const nextStageKey = entry
        ? `${entry.path}|${entry.modified || 0}|${entry.kind === "model3d" ? (meta ? "m" : "n") : ""}`
        : "";
      const codecBecameUnplayable =
        entry?.kind === "video" &&
        prevEntryPath === entry.path &&
        prevPlayable !== false &&
        meta?.technical?.webviewPlayable === false;

      if (nextStageKey !== lastStageKey || codecBecameUnplayable) {
        lastStageKey = nextStageKey;
        renderStage();
      }
    },
    togglePlayPause() {
      if (triggerProxyPlay) {
        triggerProxyPlay();
        return true;
      }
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
    closeLightbox,
  };
}
