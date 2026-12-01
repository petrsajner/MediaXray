// Left Column Media Browser controller (Forge-style tree + toolbar + filter/search + thumbnails + live watcher).

import { clear, copyToClipboard, h } from "./dom.js";
import { invoke, listen, openExternal, revealInExplorer } from "./ipc.js";
import { foldSequences, parentDir } from "./format.js";
import { renderFolderTree, samePath } from "./tree.js";
import { buildGridCard, buildListHead, buildListRow } from "./browserView.js";
import { showContextMenu } from "./contextMenu.js";
import { showConfirmModal, showPromptModal, showToast } from "./modal.js";
import { wireHorizontalSplitter } from "./splitters.js";

const FILTERS = [
  ["all", "All"],
  ["image", "Images"],
  ["video", "Videos"],
  ["audio", "Audio"],
  ["model3d", "3D"],
  ["has_ai", "Has AI"],
  ["no_ai", "No AI"],
  ["watermark", "⚠ Watermark / C2PA"],
];

export function createBrowser(rootEl, { appState, persistState, callbacks }) {
  const treeChildren = new Map(); // path -> array of subdir entries | "loading"
  let drives = [];
  let quickAccess = [];
  let rawEntries = []; // current folder entries from Rust
  let visibleEntries = []; // after filter, search, sequence fold & sort
  const badgeMap = new Map(); // path -> QuickMetaBadge
  const selected = new Set();
  let primaryPath = null;
  let lastAnchorIndex = -1;
  let activeFilter = "all";
  let searchQuery = "";
  let navGen = 0;
  let scanGen = 0;
  let scanningProgress = "";
  const history = { stack: [], index: -1 };
  const expandedSet = new Set(appState.expanded || []);

  // Build DOM skeleton
  clear(rootEl);
  const treeEl = h("div", { class: "browser-tree-wrap", role: "tree", "aria-label": "Folder Tree" });
  const treeSplit = h("div", {
    class: "splitter splitter-h",
    role: "separator",
    "aria-orientation": "horizontal",
    title: "Drag to resize folder tree",
  });
  const toolbarEl = h("div", { class: "browser-toolbar" });
  const filesEl = h("div", { class: "browser-files", tabindex: "0" });
  const footerEl = h("div", { class: "browser-footer" });
  rootEl.append(treeEl, treeSplit, toolbarEl, filesEl, footerEl);

  wireHorizontalSplitter(treeSplit, {
    onDrag: (ev) => {
      const rect = rootEl.getBoundingClientRect();
      const px = Math.max(90, Math.min(rect.height * 0.6, ev.clientY - rect.top));
      appState.treeHeightPx = Math.round(px);
      document.documentElement.style.setProperty("--tree-h", `${appState.treeHeightPx}px`);
    },
    onEnd: persistState,
  });

  // Lazy image observer so thousands of thumbnails load smoothly on demand
  const imgObserver = new IntersectionObserver(
    (entries) => {
      for (const io of entries) {
        if (!io.isIntersecting) continue;
        const img = io.target;
        const src = img.dataset.lazySrc;
        if (src) {
          img.src = src;
          delete img.dataset.lazySrc;
        }
        imgObserver.unobserve(img);
      }
    },
    { root: filesEl, rootMargin: "260px 0px" },
  );
  const observeImg = (img) => imgObserver.observe(img);

  // ── Toolbar ──
  const searchInput = h("input", {
    class: "search-input",
    type: "text",
    placeholder: "Search filenames, prompts, models, LoRAs… (Ctrl+F)",
    oninput: (e) => {
      searchQuery = e.target.value;
      clearBtn.style.display = searchQuery ? "" : "none";
      renderFiles();
    },
  });
  const clearBtn = h(
    "button",
    {
      class: "search-clear",
      type: "button",
      title: "Clear search",
      style: { display: "none" },
      onclick: () => {
        searchQuery = "";
        searchInput.value = "";
        clearBtn.style.display = "none";
        renderFiles();
        searchInput.focus();
      },
    },
    "×",
  );

  const filterChipsWrap = h("div", { class: "filter-chips" });
  const sortSelect = h(
    "select",
    {
      class: "toolbar-select",
      title: "Sort files",
      onchange: (e) => {
        appState.sort.key = e.target.value;
        persistState();
        renderFiles();
      },
    },
    h("option", { value: "name", selected: appState.sort.key === "name" }, "Name"),
    h("option", { value: "modified", selected: appState.sort.key === "modified" }, "Modified"),
    h("option", { value: "size", selected: appState.sort.key === "size" }, "Size"),
    h("option", { value: "type", selected: appState.sort.key === "type" }, "Type"),
  );

  const sortDirBtn = h("button", {
    class: "btn btn-sm",
    type: "button",
    title: "Toggle ascending / descending",
    onclick: () => {
      appState.sort.dir = appState.sort.dir === "asc" ? "desc" : "asc";
      sortDirBtn.textContent = appState.sort.dir === "asc" ? "↑" : "↓";
      persistState();
      renderFiles();
    },
  }, appState.sort.dir === "asc" ? "↑" : "↓");

  const viewGridBtn = h("button", {
    class: `btn btn-sm${appState.view === "grid" ? " active" : ""}`,
    type: "button",
    title: "Thumbnail Grid view",
    onclick: () => setView("grid"),
  }, "Grid");

  const viewListBtn = h("button", {
    class: `btn btn-sm${appState.view === "list" ? " active" : ""}`,
    type: "button",
    title: "List view with thumbnails",
    onclick: () => setView("list"),
  }, "List");

  const thumbSlider = h("input", {
    class: "thumb-slider",
    type: "range",
    min: "100",
    max: "280",
    step: "8",
    value: String(appState.thumbSize || 164),
    title: "Thumbnail card size",
    oninput: (e) => {
      appState.thumbSize = Number(e.target.value);
      document.documentElement.style.setProperty("--thumb-size", `${appState.thumbSize}px`);
    },
    onchange: () => persistState(),
  });
  document.documentElement.style.setProperty("--thumb-size", `${appState.thumbSize || 164}px`);

  const subfoldersBtn = h("button", {
    class: `btn btn-sm${appState.recursive ? " active" : ""}`,
    type: "button",
    title: "Include media from all subfolders recursively",
    onclick: () => {
      appState.recursive = !appState.recursive;
      subfoldersBtn.classList.toggle("active", appState.recursive);
      persistState();
      if (appState.cwd) navigate(appState.cwd, false);
    },
  }, "Subfolders");

  const seqBtn = h("button", {
    class: `btn btn-sm${appState.groupSeq ? " active" : ""}`,
    type: "button",
    title: "Group numbered VFX image sequences (OFF by default for ComfyUI outputs)",
    onclick: () => {
      appState.groupSeq = !appState.groupSeq;
      seqBtn.classList.toggle("active", appState.groupSeq);
      persistState();
      renderFiles();
    },
  }, "Seq");

  function setView(v) {
    appState.view = v;
    viewGridBtn.classList.toggle("active", v === "grid");
    viewListBtn.classList.toggle("active", v === "list");
    persistState();
    renderFiles();
  }

  function renderFilterChips() {
    clear(filterChipsWrap);
    for (const [id, label] of FILTERS) {
      filterChipsWrap.appendChild(
        h(
          "button",
          {
            class: `chip${activeFilter === id ? " active" : ""}${id === "watermark" ? " chip-warn" : ""}`,
            type: "button",
            onclick: () => {
              activeFilter = id;
              renderFilterChips();
              renderFiles();
            },
          },
          label,
        ),
      );
    }
  }
  renderFilterChips();

  toolbarEl.append(
    h("div", { class: "toolbar-row" }, h("div", { class: "search-wrap" }, searchInput, clearBtn)),
    h("div", { class: "toolbar-row" }, filterChipsWrap),
    h(
      "div",
      { class: "toolbar-row" },
      sortSelect,
      sortDirBtn,
      viewGridBtn,
      viewListBtn,
      h("label", { class: "thumb-slider-wrap" }, "Size", thumbSlider),
      h("span", { class: "toolbar-spacer" }),
      subfoldersBtn,
      seqBtn,
    ),
  );

  // ── Folder Tree ──
  function paintTree() {
    renderFolderTree(
      treeEl,
      {
        quickAccess,
        favorites: appState.favorites || [],
        drives,
        expanded: expandedSet,
        selected: appState.cwd,
        childrenOf: (p) => treeChildren.get(p),
      },
      {
        onSelect: (p) => navigate(p, true),
        onToggle: (p) => toggleExpand(p),
        onContext: (p, ev) => showFolderMenu(p, ev),
      },
    );
  }

  async function toggleExpand(path) {
    if (expandedSet.has(path)) {
      expandedSet.delete(path);
      appState.expanded = [...expandedSet];
      persistState();
      paintTree();
      return;
    }
    expandedSet.add(path);
    appState.expanded = [...expandedSet];
    persistState();
    if (!treeChildren.has(path)) {
      treeChildren.set(path, "loading");
      paintTree();
      try {
        const listing = await invoke("list_dir", { path });
        treeChildren.set(
          path,
          listing.entries.filter((e) => e.isDir),
        );
      } catch {
        treeChildren.set(path, []);
      }
    }
    paintTree();
  }

  async function revealInTree(path) {
    if (!path) return;
    const norm = path.replace(/\//g, "\\").replace(/\\+$/, "");
    const parts = norm.split("\\").filter(Boolean);
    const ancestors = [];
    let acc = "";
    for (let i = 0; i < parts.length - 1; i++) {
      if (i === 0 && /^[A-Za-z]:$/.test(parts[i])) {
        acc = parts[i] + "\\";
      } else {
        acc = acc.endsWith("\\") ? acc + parts[i] : `${acc}\\${parts[i]}`;
      }
      ancestors.push(acc);
    }
    for (const anc of ancestors) {
      expandedSet.add(anc);
      if (!treeChildren.has(anc)) {
        try {
          const res = await invoke("list_dir", { path: anc });
          treeChildren.set(
            anc,
            res.entries.filter((e) => e.isDir),
          );
        } catch {
          treeChildren.set(anc, []);
        }
      }
    }
    appState.expanded = [...expandedSet].slice(-60);
    paintTree();
  }

  function showFolderMenu(path, ev) {
    const isFav = (appState.favorites || []).some((f) => samePath(f, path));
    showContextMenu(ev.clientX, ev.clientY, [
      { label: "Open Folder", action: () => navigate(path, true) },
      {
        label: isFav ? "Remove from Favorites" : "Add to Favorites",
        action: () => {
          if (isFav) {
            appState.favorites = appState.favorites.filter((f) => !samePath(f, path));
          } else {
            appState.favorites = [...(appState.favorites || []), path];
          }
          persistState();
          paintTree();
        },
      },
      "---",
      { label: "Reveal in Explorer", action: () => revealInExplorer(path) },
      {
        label: "Copy Folder Path",
        action: async () => {
          await copyToClipboard(path);
          showToast("Folder path copied", "ok");
        },
      },
    ]);
  }

  // ── Navigation & Background Metadata Scanning ──
  async function navigate(path, push = true, { preserveSelection = false } = {}) {
    if (!path) return;
    const gen = ++navGen;
    const prevPrimary = preserveSelection ? primaryPath : null;
    const prevSel = preserveSelection ? new Set(selected) : new Set();

    appState.cwd = path;
    if (push) {
      history.stack = history.stack.slice(0, history.index + 1);
      if (history.stack[history.stack.length - 1] !== path) {
        history.stack.push(path);
        history.index = history.stack.length - 1;
      }
    }

    // Track recent folders
    appState.recentFolders = [
      path,
      ...(appState.recentFolders || []).filter((p) => !samePath(p, path)),
    ].slice(0, 12);

    callbacks.onFolderChanged?.(path, {
      canBack: history.index > 0,
      canForward: history.index < history.stack.length - 1,
      canUp: Boolean(parentDir(path)),
    });

    if (!preserveSelection) {
      selected.clear();
      primaryPath = null;
      lastAnchorIndex = -1;
      callbacks.onSelectionChanged?.(null, []);
      clear(filesEl);
      filesEl.appendChild(
        h("div", { class: "empty-state" }, h("div", { class: "empty-title" }, "Loading folder…")),
      );
    }

    paintTree();
    revealInTree(path);
    invoke("watch_folder", { path, recursive: appState.recursive }).catch(() => {});

    let listing;
    try {
      listing = appState.recursive
        ? await invoke("list_dir_recursive", { path })
        : await invoke("list_dir", { path });
    } catch (err) {
      if (gen !== navGen) return;
      clear(filesEl);
      filesEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "⚠️"),
          h("div", { class: "empty-title" }, "Cannot open folder"),
          h("div", {}, String(err)),
        ),
      );
      return;
    }
    if (gen !== navGen) return;

    rawEntries = listing.entries || [];
    if (!appState.recursive) {
      treeChildren.set(
        path,
        rawEntries.filter((e) => e.isDir),
      );
      paintTree();
    }

    // Restore or auto-select first media item
    if (preserveSelection) {
      selected.clear();
      const validPaths = new Set(rawEntries.map((e) => e.path));
      for (const p of prevSel) {
        if (validPaths.has(p)) selected.add(p);
      }
      primaryPath = prevPrimary && validPaths.has(prevPrimary) ? prevPrimary : null;
    }

    persistState();
    renderFiles();

    // If nothing selected yet, auto-select first media file for instant inspection!
    if (!primaryPath) {
      const firstMedia = visibleEntries.find((e) => !e.isDir && e.isMedia);
      if (firstMedia) {
        selectSingle(firstMedia, { focusList: false });
      }
    } else {
      const entry = rawEntries.find((e) => e.path === primaryPath);
      if (entry) callbacks.onSelectionChanged?.(entry, selectedMediaEntries());
    }

    // Kick off fast asynchronous Rust header scan for AI badges + prompt search
    startBackgroundBadgeScan(rawEntries);
  }

  async function startBackgroundBadgeScan(entries) {
    const myScan = ++scanGen;
    const mediaPaths = entries.filter((e) => !e.isDir && e.isMedia).map((e) => e.path);
    if (!mediaPaths.length) {
      scanningProgress = "";
      renderFooter();
      return;
    }

    const CHUNK = 36;
    let done = 0;
    for (let i = 0; i < mediaPaths.length; i += CHUNK) {
      if (myScan !== scanGen) return;
      const batch = mediaPaths.slice(i, i + CHUNK);
      scanningProgress = `Scanning metadata ${Math.min(mediaPaths.length, done + batch.length)}/${mediaPaths.length}…`;
      renderFooter();
      try {
        const res = await invoke("scan_badges", { paths: batch, probeVideos: true });
        if (myScan !== scanGen) return;
        for (const b of res) {
          badgeMap.set(b.path, b);
        }
        done += batch.length;
        // Live update cards/filters as badges arrive
        if (searchQuery || activeFilter === "has_ai" || activeFilter === "no_ai" || activeFilter === "watermark") {
          renderFiles();
        } else {
          patchVisibleBadges(res);
        }
      } catch {
        // continue scanning remaining chunks
      }
    }
    if (myScan === scanGen) {
      scanningProgress = "";
      renderFooter();
    }
  }

  function patchVisibleBadges(updatedBadges) {
    if (!updatedBadges.length) return;
    // Fast surgical re-render without resetting scroll position
    const scrollTop = filesEl.scrollTop;
    renderFiles();
    filesEl.scrollTop = scrollTop;
  }

  // ── Filter, Sort & Render ──
  function computeVisible() {
    let list = rawEntries.filter((e) => e.isDir || e.isMedia);
    if (appState.groupSeq) {
      list = foldSequences(list);
    }

    const q = searchQuery.trim().toLowerCase();

    list = list.filter((e) => {
      if (e.isDir) {
        if (activeFilter !== "all") return false;
        return !q || e.name.toLowerCase().includes(q);
      }
      const b = badgeMap.get(e.path);
      if (activeFilter === "image" && e.kind !== "image") return false;
      if (activeFilter === "video" && e.kind !== "video") return false;
      if (activeFilter === "audio" && e.kind !== "audio") return false;
      if (activeFilter === "model3d" && e.kind !== "model3d") return false;
      if (activeFilter === "has_ai" && !b?.hasAi) return false;
      if (activeFilter === "no_ai" && b?.hasAi) return false;
      if (activeFilter === "watermark" && !(b?.hasWatermarkWarning || b?.hasC2pa)) return false;

      if (q) {
        const inName = e.name.toLowerCase().includes(q);
        const inMeta = b?.searchText?.includes(q) || false;
        return inName || inMeta;
      }
      return true;
    });

    const dir = appState.sort.dir === "desc" ? -1 : 1;
    const key = appState.sort.key || "name";
    list.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      let cmp = 0;
      if (key === "modified") cmp = (a.modified || 0) - (b.modified || 0);
      else if (key === "size") cmp = (a.size || 0) - (b.size || 0);
      else if (key === "type") cmp = (a.ext || "").localeCompare(b.ext || "");
      else cmp = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
      return cmp * dir;
    });

    return list;
  }

  function renderFiles() {
    visibleEntries = computeVisible();
    clear(filesEl);

    if (!appState.cwd) {
      filesEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "🔍"),
          h("div", { class: "empty-title" }, "Select a folder to inspect AI media"),
          h("div", {}, "Pick a folder from the tree above, click Open Folder, or drag & drop a folder here."),
        ),
      );
      renderFooter();
      return;
    }

    if (!visibleEntries.length) {
      filesEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "📂"),
          h("div", { class: "empty-title" }, searchQuery || activeFilter !== "all" ? "No matching media" : "No media files in this folder"),
          searchQuery || activeFilter !== "all"
            ? h(
                "button",
                {
                  class: "btn btn-sm",
                  type: "button",
                  onclick: () => {
                    searchQuery = "";
                    searchInput.value = "";
                    clearBtn.style.display = "none";
                    activeFilter = "all";
                    renderFilterChips();
                    renderFiles();
                  },
                },
                "Reset filters",
              )
            : null,
        ),
      );
      renderFooter();
      return;
    }

    const handlers = {
      onSelect: handleItemClick,
      onOpen: handleItemOpen,
      onContext: handleItemContext,
    };

    if (appState.view === "list") {
      const wrap = h("div", { class: "file-list" }, buildListHead());
      for (const entry of visibleEntries) {
        wrap.appendChild(
          buildListRow(entry, {
            selected,
            badgeInfo: badgeMap.get(entry.path),
            observeImg,
            handlers,
          }),
        );
      }
      filesEl.appendChild(wrap);
    } else {
      const grid = h("div", { class: "file-grid" });
      const thumbWidth = Math.max(220, Math.min(480, Math.round((appState.thumbSize || 164) * 1.6)));
      for (const entry of visibleEntries) {
        grid.appendChild(
          buildGridCard(entry, {
            selected,
            badgeInfo: badgeMap.get(entry.path),
            thumbWidth,
            observeImg,
            handlers,
          }),
        );
      }
      filesEl.appendChild(grid);
    }

    renderFooter();
  }

  function renderFooter() {
    clear(footerEl);
    const mediaCount = visibleEntries.filter((e) => !e.isDir).length;
    const selCount = selected.size;
    footerEl.append(
      h("span", {}, `${mediaCount} media${mediaCount === 1 ? "" : " files"}`),
      selCount ? h("span", {}, `· ${selCount} selected`) : null,
      scanningProgress ? h("span", { class: "scan-progress" }, scanningProgress) : null,
    );
  }

  // ── Selection & Fast Arrow Navigation ──
  function selectedMediaEntries() {
    return visibleEntries.filter((e) => !e.isDir && selected.has(e.path));
  }

  function updateSelectionClasses() {
    const nodes = filesEl.querySelectorAll("[data-path]");
    for (const node of nodes) {
      node.classList.toggle("selected", selected.has(node.dataset.path));
    }
    renderFooter();
  }

  function scrollIntoViewIfNeeded(path) {
    const el = filesEl.querySelector(`[data-path="${CSS.escape(path)}"]`);
    if (el) el.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function selectSingle(entry, { focusList = true } = {}) {
    selected.clear();
    selected.add(entry.path);
    primaryPath = entry.path;
    lastAnchorIndex = visibleEntries.findIndex((e) => e.path === entry.path);
    updateSelectionClasses();
    scrollIntoViewIfNeeded(entry.path);
    if (focusList) filesEl.focus({ preventScroll: true });
    callbacks.onSelectionChanged?.(entry.isDir ? null : entry, selectedMediaEntries());
  }

  function handleItemClick(entry, ev) {
    const idx = visibleEntries.findIndex((e) => e.path === entry.path);
    if (ev.shiftKey && lastAnchorIndex >= 0 && idx >= 0) {
      const [lo, hi] = [Math.min(lastAnchorIndex, idx), Math.max(lastAnchorIndex, idx)];
      if (!ev.ctrlKey && !ev.metaKey) selected.clear();
      for (let i = lo; i <= hi; i++) {
        if (!visibleEntries[i].isDir) selected.add(visibleEntries[i].path);
      }
      primaryPath = entry.path;
      updateSelectionClasses();
      callbacks.onSelectionChanged?.(entry.isDir ? null : entry, selectedMediaEntries());
      return;
    }
    if (ev.ctrlKey || ev.metaKey) {
      if (selected.has(entry.path)) {
        selected.delete(entry.path);
        if (primaryPath === entry.path) {
          primaryPath = [...selected].pop() || null;
        }
      } else {
        selected.add(entry.path);
        primaryPath = entry.path;
        lastAnchorIndex = idx;
      }
      updateSelectionClasses();
      const primEntry = visibleEntries.find((e) => e.path === primaryPath) || null;
      callbacks.onSelectionChanged?.(primEntry && !primEntry.isDir ? primEntry : null, selectedMediaEntries());
      return;
    }
    selectSingle(entry);
  }

  function handleItemOpen(entry) {
    if (entry.isDir) {
      navigate(entry.path, true);
    } else {
      callbacks.onOpenLightbox?.(entry);
    }
  }

  function handleItemContext(entry, ev) {
    if (!selected.has(entry.path)) {
      selectSingle(entry);
    }
    if (entry.isDir) {
      showFolderMenu(entry.path, ev);
      return;
    }
    const selList = selectedMediaEntries();
    const multi = selList.length > 1;
    showContextMenu(ev.clientX, ev.clientY, [
      { label: "Open Lightbox", kbd: "Enter", action: () => callbacks.onOpenLightbox?.(entry), disabled: multi },
      { label: "Open in Default App", action: () => openExternal(entry.path), disabled: multi },
      { label: "Reveal in Explorer", action: () => revealInExplorer(entry.path) },
      "---",
      { label: "Copy Prompt", kbd: "Ctrl+C", action: () => callbacks.onCopyPrompt?.(entry), disabled: multi },
      {
        label: "Copy File Path",
        action: async () => {
          await copyToClipboard(selList.map((e) => e.path).join("\n"));
          showToast("Path copied", "ok");
        },
      },
      "---",
      {
        label: multi ? `Clean Metadata (${selList.length} files)…` : "Clean / Edit Metadata…",
        action: () => callbacks.onJumpToEditTab?.(),
      },
      {
        label: multi ? `Export Metadata (${selList.length} files) as JSON…` : "Export Metadata as JSON…",
        action: () => callbacks.onExportBatch?.("json", selList),
      },
      {
        label: multi ? `Export Metadata (${selList.length} files) as CSV…` : "Export Metadata as TXT…",
        action: () => callbacks.onExportBatch?.(multi ? "csv" : "txt", selList),
      },
      "---",
      { label: "Rename…", kbd: "F2", action: () => renameSelected(), disabled: multi },
      { label: multi ? `Move ${selList.length} Files to Folder…` : "Move to Folder…", action: () => moveSelected() },
      {
        label: multi ? `Move ${selList.length} Files to Recycle Bin` : "Move to Recycle Bin",
        kbd: "Del",
        danger: true,
        action: () => trashSelected(),
      },
    ]);
  }

  function computeGridColumns() {
    if (appState.view === "list") return 1;
    const grid = filesEl.querySelector(".file-grid");
    if (!grid || grid.children.length < 2) return 1;
    const firstTop = grid.children[0].getBoundingClientRect().top;
    let cols = 1;
    for (let i = 1; i < grid.children.length; i++) {
      if (Math.abs(grid.children[i].getBoundingClientRect().top - firstTop) < 4) cols++;
      else break;
    }
    return Math.max(1, cols);
  }

  function moveSelection(delta) {
    if (!visibleEntries.length) return;
    let cur = visibleEntries.findIndex((e) => e.path === primaryPath);
    if (cur < 0) cur = 0;
    else cur = Math.max(0, Math.min(visibleEntries.length - 1, cur + delta));
    selectSingle(visibleEntries[cur]);
  }

  async function renameSelected() {
    const entry = visibleEntries.find((e) => e.path === primaryPath);
    if (!entry || entry.isDir) return;
    const next = await showPromptModal({
      title: "Rename File",
      label: "New file name",
      initialValue: entry.name,
      confirmLabel: "Rename",
    });
    if (!next || next === entry.name) return;
    try {
      const newPath = await invoke("rename_file", { path: entry.path, newName: next });
      primaryPath = newPath;
      selected.clear();
      selected.add(newPath);
      showToast(`Renamed to ${next}`, "ok");
      await navigate(appState.cwd, false, { preserveSelection: true });
    } catch (err) {
      showToast(String(err), "err");
    }
  }

  async function moveSelected() {
    const list = selectedMediaEntries();
    if (!list.length) return;
    const dst = await invoke("pick_folder", {
      initial: appState.cwd,
      title: `Move ${list.length} file${list.length > 1 ? "s" : ""} to…`,
    });
    if (!dst) return;
    try {
      const res = await invoke("move_files", {
        paths: list.map((e) => e.path),
        targetDir: dst,
      });
      if (res.failed.length) {
        showToast(`Moved ${res.succeeded.length}, failed ${res.failed.length}`, "warn");
      } else {
        showToast(`Moved ${res.succeeded.length} file${res.succeeded.length === 1 ? "" : "s"}`, "ok");
      }
      await navigate(appState.cwd, false, { preserveSelection: false });
    } catch (err) {
      showToast(String(err), "err");
    }
  }

  async function trashSelected() {
    const list = selectedMediaEntries();
    if (!list.length) return;
    const ok = await showConfirmModal({
      title: "Move to Recycle Bin",
      message:
        list.length === 1
          ? `Move "${list[0].name}" to the Windows Recycle Bin?`
          : `Move ${list.length} selected files to the Windows Recycle Bin?`,
      confirmLabel: "Move to Recycle Bin",
      danger: true,
    });
    if (!ok) return;

    // Remember next neighbor so rapid triage keeps moving smoothly
    const curIdx = visibleEntries.findIndex((e) => e.path === primaryPath);
    try {
      const res = await invoke("trash_files", { paths: list.map((e) => e.path) });
      if (res.failed.length) {
        showToast(`Trashed ${res.succeeded.length}, failed ${res.failed.length}`, "warn");
      } else {
        showToast(`Moved ${res.succeeded.length} file${res.succeeded.length === 1 ? "" : "s"} to Recycle Bin`, "ok");
      }
      await navigate(appState.cwd, false, { preserveSelection: false });
      if (visibleEntries.length && curIdx >= 0) {
        const nextEntry = visibleEntries[Math.min(curIdx, visibleEntries.length - 1)];
        if (nextEntry && !nextEntry.isDir) selectSingle(nextEntry);
      }
    } catch (err) {
      showToast(String(err), "err");
    }
  }

  // Live folder watcher event from Rust `notify`
  let watchTimer = 0;
  listen("folder-changed", () => {
    if (!appState.cwd) return;
    clearTimeout(watchTimer);
    watchTimer = setTimeout(() => {
      navigate(appState.cwd, false, { preserveSelection: true });
    }, 280);
  });

  // ── Init Drives & Quick Access ──
  async function init() {
    try {
      [drives, quickAccess] = await Promise.all([
        invoke("list_drives"),
        invoke("get_default_folders"),
      ]);
    } catch {
      drives = [];
      quickAccess = [];
    }
    paintTree();
    if (appState.cwd) {
      await navigate(appState.cwd, true);
    } else if (quickAccess.length) {
      const pics = quickAccess.find(([l]) => l === "Pictures") || quickAccess[0];
      if (pics) await navigate(pics[1], true);
    } else {
      renderFiles();
    }
  }

  return {
    init,
    navigate,
    refresh: () => appState.cwd && navigate(appState.cwd, false, { preserveSelection: true }),
    goBack: () => {
      if (history.index > 0) {
        history.index--;
        navigate(history.stack[history.index], false);
      }
    },
    goForward: () => {
      if (history.index < history.stack.length - 1) {
        history.index++;
        navigate(history.stack[history.index], false);
      }
    },
    goUp: () => {
      const up = parentDir(appState.cwd);
      if (up) navigate(up, true);
    },
    focusSearch: () => {
      searchInput.focus();
      searchInput.select();
    },
    clearSearchIfActive: () => {
      if (!searchQuery) return false;
      searchQuery = "";
      searchInput.value = "";
      clearBtn.style.display = "none";
      renderFiles();
      return true;
    },
    selectAll: () => {
      selected.clear();
      for (const e of visibleEntries) {
        if (!e.isDir) selected.add(e.path);
      }
      if (!primaryPath && selected.size) primaryPath = [...selected][0];
      updateSelectionClasses();
      const prim = visibleEntries.find((e) => e.path === primaryPath) || null;
      callbacks.onSelectionChanged?.(prim, selectedMediaEntries());
    },
    handleArrowKey: (key) => {
      const cols = computeGridColumns();
      if (key === "ArrowRight") moveSelection(1);
      else if (key === "ArrowLeft") moveSelection(-1);
      else if (key === "ArrowDown") moveSelection(cols);
      else if (key === "ArrowUp") moveSelection(-cols);
      else if (key === "Home") {
        if (visibleEntries.length) selectSingle(visibleEntries[0]);
      } else if (key === "End") {
        if (visibleEntries.length) selectSingle(visibleEntries[visibleEntries.length - 1]);
      }
    },
    openSelected: () => {
      const entry = visibleEntries.find((e) => e.path === primaryPath);
      if (entry) handleItemOpen(entry);
    },
    renameSelected,
    moveSelected,
    trashSelected,
    getSelectedMedia: selectedMediaEntries,
    getPrimaryEntry: () => visibleEntries.find((e) => e.path === primaryPath) || null,
    invalidateBadge: (p) => badgeMap.delete(p),
  };
}
