// MediaXray bootstrap: topbar, theme switcher, splitters, OS drag-drop, keyboard shortcuts & wiring.

import { clear, copyToClipboard, h } from "./modules/dom.js";
import { initIpc, invoke, listen } from "./modules/ipc.js";
import { fmtBytes, parentDir, splitBreadcrumbs } from "./modules/format.js";
import { initMainSplitters } from "./modules/splitters.js";
import { createBrowser } from "./modules/browser.js";
import { createPreview } from "./modules/preview.js";
import { createInspector } from "./modules/inspector.js";
import { showShortcutsModal, showToast } from "./modules/modal.js";

async function boot() {
  await initIpc();

  let appInfo = { name: "MediaXray", version: "0.2.4", copyright: "© 2026 Petr Sajner" };
  try {
    appInfo = await invoke("get_app_info");
  } catch {}
  document.title = `${appInfo.name} v${appInfo.version}`;

  let appState;
  try {
    appState = await invoke("load_app_state");
  } catch {
    appState = {
      favorites: [],
      expanded: [],
      recentFolders: [],
      cwd: null,
      theme: "dark",
      view: "grid",
      thumbSize: 164,
      sort: { key: "name", dir: "asc" },
      groupSeq: false,
      recursive: false,
      mediaOnly: true,
      colLeftPct: 52,
      treeHeightPx: 210,
      previewHeightPct: 42,
    };
  }

  // Apply saved theme immediately
  const applyTheme = (theme) => {
    appState.theme = theme === "light" ? "light" : "dark";
    document.documentElement.setAttribute("data-theme", appState.theme);
  };
  applyTheme(appState.theme);

  let saveTimer = 0;
  const persistState = () => {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      invoke("save_app_state", { state: appState }).catch(() => {});
    }, 300);
  };

  initMainSplitters({ state: appState, onPersist: persistState });

  let inspectGen = 0;
  let browser;
  let preview;
  let inspector;

  // ── Top Bar ──
  const topbar = document.getElementById("topbar");
  const backBtn = h("button", { class: "btn btn-icon", type: "button", title: "Back", disabled: true, onclick: () => browser?.goBack() }, "←");
  const fwdBtn = h("button", { class: "btn btn-icon", type: "button", title: "Forward", disabled: true, onclick: () => browser?.goForward() }, "→");
  const upBtn = h("button", { class: "btn btn-icon", type: "button", title: "Parent folder", disabled: true, onclick: () => browser?.goUp() }, "↑");
  const refreshBtn = h("button", { class: "btn btn-icon", type: "button", title: "Refresh (F5)", onclick: () => browser?.refresh() }, "↻");
  const openBtn = h(
    "button",
    {
      class: "btn btn-primary",
      type: "button",
      title: "Choose folder to inspect",
      onclick: async () => {
        const picked = await invoke("pick_folder", {
          initial: appState.cwd,
          title: "Select Media Folder",
        });
        if (picked) browser?.navigate(picked, true);
      },
    },
    "Open Folder",
  );
  const pathBar = h("div", { class: "topbar-path" });
  const themeBtn = h(
    "button",
    {
      class: "btn btn-icon",
      type: "button",
      title: "Switch Dark / Light theme",
      onclick: () => {
        applyTheme(appState.theme === "dark" ? "light" : "dark");
        themeBtn.textContent = appState.theme === "dark" ? "☀" : "🌙";
        persistState();
      },
    },
    appState.theme === "dark" ? "☀" : "🌙",
  );
  const cacheBtn = h(
    "button",
    {
      class: "btn btn-sm",
      type: "button",
      title: "Clear cached thumbnails, previews, and metadata",
      onclick: async () => {
        try {
          const freed = await invoke("clear_media_cache");
          browser?.clearBadgeCache();
          showToast(`Cache cleared (${fmtBytes(freed)} freed)`, "ok");
          await browser?.refresh();
        } catch (err) {
          showToast(String(err), "err");
        }
      },
    },
    "Clear Cache",
  );
  const livePill = h(
    "span",
    { class: "live-pill", title: "Live folder watch", style: { display: "none" } },
    h("span", { class: "live-dot" }),
    "Live",
  );
  const helpBtn = h(
    "button",
    {
      class: "btn btn-icon",
      type: "button",
      title: "Keyboard Shortcuts & About (?)",
      onclick: () => showShortcutsModal(appInfo),
    },
    "?",
  );

  topbar.append(
    h(
      "div",
      { class: "brand" },
      h("span", { class: "brand-mark" }, "X"),
      appInfo.name,
      h(
        "span",
        {
          class: "brand-ver",
          title: `${appInfo.name} v${appInfo.version} — ${appInfo.copyright}`,
          onclick: () => showShortcutsModal(appInfo),
        },
        `v${appInfo.version}`,
      ),
    ),
    openBtn,
    h("div", { class: "topbar-nav" }, backBtn, fwdBtn, upBtn, refreshBtn),
    pathBar,
    h(
      "div",
      { class: "topbar-right" },
      h("span", { class: "topbar-copy", title: `${appInfo.name} v${appInfo.version}` }, appInfo.copyright),
      livePill,
      cacheBtn,
      themeBtn,
      helpBtn,
    ),
  );

  function renderBreadcrumbs(path) {
    clear(pathBar);
    if (!path) {
      pathBar.appendChild(h("span", { class: "crumb-empty" }, "No folder opened"));
      return;
    }
    const crumbs = splitBreadcrumbs(path);
    crumbs.forEach((c, idx) => {
      if (idx > 0) pathBar.appendChild(h("span", { class: "crumb-sep" }, "›"));
      pathBar.appendChild(
        h(
          "button",
          {
            class: "crumb-btn",
            type: "button",
            title: c.path,
            onclick: () => browser?.navigate(c.path, true),
          },
          c.label,
        ),
      );
    });
  }

  // ── Shared Export Handler ──
  async function handleExport(format, entries) {
    const list = entries?.length ? entries : browser?.getSelectedMedia() || [];
    if (!list.length) return;
    const expandedPaths = [];
    for (const e of list) {
      if (e.isSeq && e.seqMembers?.length) expandedPaths.push(...e.seqMembers);
      else expandedPaths.push(e.path);
    }
    const defaultName =
      expandedPaths.length === 1
        ? `${list[0].name}.metadata.${format}`
        : `mediaxray_export_${expandedPaths.length}_files.${format}`;
    const outPath = await invoke("pick_save_file", {
      defaultName,
      initialDir: appState.cwd,
      filterName: `${format.toUpperCase()} Files`,
      filterExts: [format],
    });
    if (!outPath) return;
    try {
      await invoke("export_metadata", {
        paths: expandedPaths,
        outputPath: outPath,
        format,
      });
      showToast(`Exported ${expandedPaths.length} item${expandedPaths.length === 1 ? "" : "s"} to ${format.toUpperCase()}`, "ok");
    } catch (err) {
      showToast(String(err), "err");
    }
  }

  // ── Selection -> Instant Preview + Async Full Inspection ──
  async function onSelectionChanged(entry, selectedList) {
    const gen = ++inspectGen;
    if (!entry) {
      preview.update(null, null, selectedList);
      inspector.update(null, null, selectedList);
      return;
    }
    // Paint preview immediately while full Rust metadata loads
    preview.update(entry, null, selectedList);
    inspector.setLoading(entry, selectedList);

    try {
      const meta = await invoke("inspect_file", { path: entry.path });
      if (gen !== inspectGen) return;
      preview.update(entry, meta, selectedList);
      inspector.update(entry, meta, selectedList);
    } catch (err) {
      if (gen !== inspectGen) return;
      showToast(`Metadata read error: ${err}`, "err");
    }
  }

  // ── Mount Controllers ──
  preview = createPreview(document.getElementById("preview-pane"), {
    callbacks: {
      onJumpToEditTab: () => inspector.switchToTab("edit"),
      onExportBatch: handleExport,
      onRenameSelected: () => browser.renameSelected(),
      onMoveSelected: () => browser.moveSelected(),
      onTrashSelected: () => browser.trashSelected(),
      onStepSelection: (delta) => browser.handleArrowKey(delta > 0 ? "ArrowRight" : "ArrowLeft"),
    },
  });

  inspector = createInspector(document.getElementById("inspector-pane"), {
    callbacks: {
      onExportBatch: handleExport,
      onFilesMutated: async (paths) => {
        for (const p of paths) browser.invalidateBadge(p);
        await browser.refresh();
        const cur = browser.getPrimaryEntry();
        if (cur && !cur.isDir) {
          onSelectionChanged(cur, browser.getSelectedMedia());
        }
      },
    },
  });

  browser = createBrowser(document.getElementById("col-left"), {
    appState,
    persistState,
    callbacks: {
      onFolderChanged: (path, nav) => {
        renderBreadcrumbs(path);
        backBtn.disabled = !nav.canBack;
        fwdBtn.disabled = !nav.canForward;
        upBtn.disabled = !nav.canUp;
      },
      onWatchState: (active) => {
        livePill.style.display = active ? "" : "none";
      },
      onSelectionChanged,
      onOpenLightbox: () => preview.openLightbox(),
      onJumpToEditTab: () => inspector.switchToTab("edit"),
      onExportBatch: handleExport,
      onCopyPrompt: async (entry) => {
        try {
          const meta = await invoke("inspect_file", { path: entry.path });
          if (meta?.ai?.prompt) {
            await copyToClipboard(meta.ai.prompt);
            showToast("Prompt copied to clipboard", "ok");
          } else {
            showToast("No prompt metadata in this file", "warn");
          }
        } catch (err) {
          showToast(String(err), "err");
        }
      },
    },
  });

  // ── OS Folder / File Drag & Drop ──
  listen("os-drop", async (ev) => {
    const paths = ev.payload;
    if (!Array.isArray(paths) || !paths.length) return;
    const first = paths[0];
    try {
      await invoke("list_dir", { path: first });
      // It's a directory!
      browser.navigate(first, true);
    } catch {
      // It's a file — open its parent directory AND select the dropped file!
      const p = parentDir(first);
      if (p) browser.navigate(p, true, { selectPath: first });
    }
  });

  function isModalOpen() {
    const mr = document.getElementById("modal-root");
    return Boolean(mr && mr.childElementCount > 0);
  }

  // ── Global Keyboard Shortcuts (lightning-fast file browsing) ──
  document.addEventListener("keydown", async (e) => {
    const tag = document.activeElement?.tagName;
    const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";

    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
      if (isModalOpen()) return;
      e.preventDefault();
      browser.focusSearch();
      return;
    }

    if (e.key === "F5") {
      if (isModalOpen()) return;
      e.preventDefault();
      browser.refresh();
      return;
    }

    if (e.key === "Escape") {
      if (isModalOpen()) return; // Let active modal close itself cleanly
      if (preview.closeLightbox()) return;
      if (inInput) {
        document.activeElement.blur();
        return;
      }
      browser.clearSearchIfActive();
      return;
    }

    if (inInput || preview.isLightboxOpen() || isModalOpen()) return;

    if (["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) {
      e.preventDefault();
      browser.handleArrowKey(e.key);
      return;
    }
    if (e.key === " ") {
      if (preview.togglePlayPause()) {
        e.preventDefault();
      }
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      browser.openSelected();
      return;
    }
    if (e.key === "Backspace") {
      e.preventDefault();
      browser.goUp();
      return;
    }
    if (e.key === "F2") {
      e.preventDefault();
      browser.renameSelected();
      return;
    }
    if (e.key === "Delete") {
      e.preventDefault();
      browser.trashSelected();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      e.preventDefault();
      browser.selectAll();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
      // Only hijack Ctrl+C when the user has NOT highlighted text on screen!
      const selText = window.getSelection?.()?.toString();
      if (!selText) {
        const meta = inspector.getCurrentMeta();
        if (meta?.ai?.prompt) {
          e.preventDefault();
          await copyToClipboard(meta.ai.prompt);
          showToast("Prompt copied to clipboard", "ok");
        }
      }
      return;
    }
    if (e.key === "?" || (e.shiftKey && e.key === "/")) {
      showShortcutsModal(appInfo);
    }
  });

  // Check FFmpeg status subtly on startup
  invoke("get_tools_status")
    .then((st) => {
      if (!st.ffmpeg || !st.ffprobe) {
        showToast("FFmpeg/FFprobe not found in PATH — video thumbnails & remux limited", "warn", 5000);
      }
    })
    .catch(() => {});

  await browser.init();
}

boot();
