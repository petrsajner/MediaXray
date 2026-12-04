// Left Column Media Browser controller:
// - Explorer-instant folder display + persistent disk metadata cache (validated by size+mtime)
// - Viewport-prioritized metadata & thumbnail loading (always prioritizes what's currently on screen!)
// - Surgical in-place DOM patching (never wipes DOM mid-click, 100% reliable folder double-click)
// - 1-click Up navigation (toolbar button + `..` card/row)
// - Full metadata search (Name + Meta | Metadata only | Filename only)

import { clear, copyToClipboard, h } from "./dom.js";
import { invoke, listen, openExternal, revealInExplorer } from "./ipc.js";
import { foldSequences, parentDir } from "./format.js";
import { renderFolderTree, samePath } from "./tree.js";
import {
  buildGridCard,
  buildListHead,
  buildListRow,
  buildParentCard,
  buildParentRow,
  patchEntryElement,
} from "./browserView.js";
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
  let rawEntries = []; // current folder listing from Rust
  let visibleEntries = []; // after filter, search, sequence fold & sort
  const badgeMap = new Map(); // path -> QuickMetaBadge
  const domByPath = new Map(); // path -> HTMLElement (for surgical in-place patching)
  const entryByPath = new Map(); // path -> entry
  const viewportPaths = new Set(); // paths currently inside/near the scroll viewport
  const selected = new Set();
  let primaryPath = null;
  let lastAnchorIndex = -1;
  let activeFilter = "all";
  let searchQuery = "";
  let searchScope = "both"; // "both" | "meta" | "name"
  let navGen = 0;
  let scanGen = 0;
  let scanRunning = false;
  let scanningProgress = "";
  let listingTruncated = false;
  let searchTimer = 0;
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

  // Observer 1: Lazy thumbnail loader (loads images right around viewport)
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
    { root: filesEl, rootMargin: "320px 0px" },
  );
  const observeImg = (img) => imgObserver.observe(img);

  // Observer 2: Viewport tracker for prioritized metadata scanning (always scans what user is looking at FIRST!)
  const cardViewportObserver = new IntersectionObserver(
    (entries) => {
      let addedVisible = false;
      for (const io of entries) {
        const p = io.target.dataset.path;
        if (!p) continue;
        if (io.isIntersecting) {
          if (!viewportPaths.has(p)) {
            viewportPaths.add(p);
            addedVisible = true;
          }
        } else {
          viewportPaths.delete(p);
        }
      }
      if (addedVisible) {
        kickViewportScheduler();
      }
    },
    { root: filesEl, rootMargin: "350px 0px" },
  );

  // ── Toolbar ──
  const upQuickBtn = h(
    "button",
    {
      class: "btn btn-sm",
      type: "button",
      title: "Go up one folder level (Backspace)",
      disabled: true,
      onclick: () => goUp(),
    },
    "↑ Up",
  );

  const searchInput = h("input", {
    class: "search-input",
    type: "text",
    placeholder: "Search filenames, prompts, models, XMP, EXIF, C2PA… (Ctrl+F)",
    oninput: (e) => {
      searchQuery = e.target.value;
      clearBtn.style.display = searchQuery ? "" : "none";
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => {
        renderFiles();
        if (searchQuery.trim()) kickViewportScheduler();
      }, 110);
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

  const searchScopeSelect = h(
    "select",
    {
      class: "search-scope-select",
      title: "Search scope",
      onchange: (e) => {
        searchScope = e.target.value;
        renderFiles();
        if (searchQuery.trim()) kickViewportScheduler();
      },
    },
    h("option", { value: "both", selected: true }, "Name + Meta"),
    h("option", { value: "meta" }, "Metadata only"),
    h("option", { value: "name" }, "Filename only"),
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

  const sortDirBtn = h(
    "button",
    {
      class: "btn btn-sm",
      type: "button",
      title: "Toggle ascending / descending",
      onclick: () => {
        appState.sort.dir = appState.sort.dir === "asc" ? "desc" : "asc";
        sortDirBtn.textContent = appState.sort.dir === "asc" ? "↑" : "↓";
        persistState();
        renderFiles();
      },
    },
    appState.sort.dir === "asc" ? "↑" : "↓",
  );

  const viewGridBtn = h(
    "button",
    {
      class: `btn btn-sm${appState.view === "grid" ? " active" : ""}`,
      type: "button",
      title: "Thumbnail Grid view",
      onclick: () => setView("grid"),
    },
    "Grid",
  );

  const viewListBtn = h(
    "button",
    {
      class: `btn btn-sm${appState.view === "list" ? " active" : ""}`,
      type: "button",
      title: "List view with thumbnails",
      onclick: () => setView("list"),
    },
    "List",
  );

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

  const subfoldersBtn = h(
    "button",
    {
      class: `btn btn-sm${appState.recursive ? " active" : ""}`,
      type: "button",
      title: "Include media from all subfolders recursively",
      onclick: () => {
        appState.recursive = !appState.recursive;
        subfoldersBtn.classList.toggle("active", appState.recursive);
        persistState();
        if (appState.cwd) navigate(appState.cwd, false);
      },
    },
    "Subfolders",
  );

  const seqBtn = h(
    "button",
    {
      class: `btn btn-sm${appState.groupSeq ? " active" : ""}`,
      type: "button",
      title: "Group numbered VFX image sequences (OFF by default for ComfyUI outputs)",
      onclick: () => {
        appState.groupSeq = !appState.groupSeq;
        seqBtn.classList.toggle("active", appState.groupSeq);
        persistState();
        renderFiles();
      },
    },
    "Seq",
  );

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
              if (id === "has_ai" || id === "no_ai" || id === "watermark") {
                kickViewportScheduler();
              }
            },
          },
          label,
        ),
      );
    }
  }
  renderFilterChips();

  toolbarEl.append(
    h(
      "div",
      { class: "toolbar-row" },
      h("div", { class: "search-wrap" }, searchInput, clearBtn),
      searchScopeSelect,
    ),
    h("div", { class: "toolbar-row" }, filterChipsWrap),
    h(
      "div",
      { class: "toolbar-row" },
      upQuickBtn,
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

  function entriesSignature(entries) {
    return entries.map((e) => `${e.path}|${e.size}|${e.modified}`).join("\n");
  }

  // ── Navigation (Explorer-instant!) ──
  async function navigate(path, push = true, { preserveSelection = false, onlyIfChanged = false, selectPath = null } = {}) {
    if (!path) return false;
    const gen = ++navGen;
    const prevSig = onlyIfChanged ? entriesSignature(rawEntries) : null;
    const prevPrimary = preserveSelection ? primaryPath : null;
    const prevSel = preserveSelection ? new Set(selected) : new Set();

    const hasUp = Boolean(parentDir(path));
    upQuickBtn.disabled = !hasUp;

    appState.cwd = path;
    if (push) {
      history.stack = history.stack.slice(0, history.index + 1);
      if (history.stack[history.stack.length - 1] !== path) {
        history.stack.push(path);
        history.index = history.stack.length - 1;
      }
    }

    appState.recentFolders = [
      path,
      ...(appState.recentFolders || []).filter((p) => !samePath(p, path)),
    ].slice(0, 12);

    callbacks.onFolderChanged?.(path, {
      canBack: history.index > 0,
      canForward: history.index < history.stack.length - 1,
      canUp: hasUp,
    });

    if (!preserveSelection) {
      scanGen++; // cancel previous folder's scan immediately
      scanRunning = false;
      scanningProgress = "";
      viewportPaths.clear();
      selected.clear();
      primaryPath = null;
      lastAnchorIndex = -1;
      callbacks.onSelectionChanged?.(null, []);
    }

    paintTree();
    // Run tree reveal & watcher non-blocking in background so folder listing never waits
    revealInTree(path);
    invoke("watch_folder", { path, recursive: appState.recursive })
      .then(() => {
        if (gen === navGen) callbacks.onWatchState?.(true);
      })
      .catch(() => {
        if (gen === navGen) callbacks.onWatchState?.(false);
      });

    let listing;
    try {
      listing = appState.recursive
        ? await invoke("list_dir_recursive", { path })
        : await invoke("list_dir", { path });
    } catch (err) {
      if (gen !== navGen) return false;
      callbacks.onWatchState?.(false);
      listingTruncated = false;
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
      return false;
    }
    if (gen !== navGen) return false;

    const nextEntries = listing.entries || [];
    listingTruncated = Boolean(listing.truncated);
    if (onlyIfChanged && prevSig === entriesSignature(nextEntries)) {
      return true; // Nothing actually changed on disk — leave DOM completely untouched!
    }

    // Invalidate cached badges for any file whose size or mtime changed
    for (const e of nextEntries) {
      const old = entryByPath.get(e.path);
      if (old && (old.size !== e.size || old.modified !== e.modified)) {
        badgeMap.delete(e.path);
      }
    }

    rawEntries = nextEntries;
    entryByPath.clear();
    for (const e of rawEntries) entryByPath.set(e.path, e);

    if (!appState.recursive) {
      treeChildren.set(
        path,
        rawEntries.filter((e) => e.isDir),
      );
      paintTree();
    }

    // Hydrate instant validated disk metadata cache (<2ms!) BEFORE first paint
    const mediaSigs = rawEntries
      .filter((e) => !e.isDir && e.isMedia && !badgeMap.has(e.path))
      .map((e) => ({ path: e.path, size: e.size, modified: e.modified }));

    if (mediaSigs.length) {
      try {
        const cached = await invoke("load_folder_cache", {
          folderPath: path,
          files: mediaSigs,
        });
        if (gen !== navGen) return false;
        for (const b of cached) {
          badgeMap.set(b.path, b);
        }
      } catch {
        // cache miss is fine
      }
    }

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

    if (selectPath) {
      const dropped = visibleEntries.find((e) => !e.isDir && samePath(e.path, selectPath));
      if (dropped) {
        selectSingle(dropped, { focusList: false, scrollIntoView: true });
      }
    }

    if (!primaryPath) {
      const firstMedia = visibleEntries.find((e) => !e.isDir && e.isMedia);
      if (firstMedia) {
        selectSingle(firstMedia, { focusList: false });
      }
    } else if (!selectPath) {
      const entry = entryByPath.get(primaryPath);
      if (entry && !entry.isDir) callbacks.onSelectionChanged?.(entry, selectedMediaEntries());
    }

    // Start viewport-prioritized metadata scanner!
    scanGen++;
    scanRunning = false;
    kickViewportScheduler();
    return true;
  }

  // ── Viewport-Prioritized Metadata Scheduler ──
  // Always scans currently visible cards FIRST (fast Rust headers + video duration probe),
  // then gently indexes off-screen files in background (and persists to disk cache).
  function needsHeaderScan(p) {
    return !badgeMap.has(p);
  }
  function needsVideoProbe(p) {
    const e = entryByPath.get(p);
    if (!e || (e.kind !== "video" && e.kind !== "audio")) return false;
    const b = badgeMap.get(p);
    return !b || !b.probed;
  }

  function kickViewportScheduler() {
    if (scanRunning) return;
    runViewportScanLoop(scanGen);
  }

  async function runViewportScanLoop(myScan) {
    scanRunning = true;
    const folderPath = appState.cwd;
    const allMedia = rawEntries.filter((e) => !e.isDir && e.isMedia);

    while (myScan === scanGen) {
      // Priority 1: Visible viewport items missing basic header metadata (pure Rust — ultra fast!)
      const visHeaders = [];
      for (const p of viewportPaths) {
        if (needsHeaderScan(p)) {
          visHeaders.push(p);
          if (visHeaders.length >= 12) break;
        }
      }
      if (visHeaders.length) {
        scanningProgress = `Loading visible metadata…`;
        renderFooter();
        await scanAndPatchBatch(visHeaders, folderPath, false, myScan);
        continue;
      }

      // Priority 2: Visible viewport videos/audio missing duration probe (small batch of 4 so UI stays instant)
      const visVideos = [];
      for (const p of viewportPaths) {
        if (needsVideoProbe(p)) {
          visVideos.push(p);
          if (visVideos.length >= 4) break;
        }
      }
      if (visVideos.length) {
        scanningProgress = `Probing visible videos…`;
        renderFooter();
        await scanAndPatchBatch(visVideos, folderPath, true, myScan);
        continue;
      }

      // Priority 3: Off-screen media header scan (fast Rust headers, zero ffprobe blocking) — makes full-folder metadata search complete!
      const offscreenHeaders = [];
      let totalScanned = 0;
      for (const e of allMedia) {
        if (needsHeaderScan(e.path)) {
          if (offscreenHeaders.length < 32) offscreenHeaders.push(e.path);
        } else {
          totalScanned++;
        }
      }
      if (offscreenHeaders.length) {
        scanningProgress = `Indexing metadata ${totalScanned}/${allMedia.length}…`;
        renderFooter();
        await scanAndPatchBatch(offscreenHeaders, folderPath, false, myScan);
        continue;
      }

      // Done!
      break;
    }

    if (myScan === scanGen) {
      scanRunning = false;
      scanningProgress = "";
      renderFooter();
    }
  }

  async function scanAndPatchBatch(paths, folderPath, probeVideos, myScan) {
    try {
      const res = await invoke("scan_badges", {
        paths,
        folderPath,
        probeVideos,
      });
      if (myScan !== scanGen) return;

      const filterDependsOnMeta =
        Boolean(searchQuery.trim() && searchScope !== "name") ||
        activeFilter === "has_ai" ||
        activeFilter === "no_ai" ||
        activeFilter === "watermark";

      let newFilterHit = false;
      for (const b of res) {
        badgeMap.set(b.path, b);
        const entry = entryByPath.get(b.path);
        const el = domByPath.get(b.path);
        if (el && entry) {
          // SURGICAL IN-PLACE PATCH — never destroys card DOM or interrupts double-click!
          patchEntryElement(el, entry, b, { isMetaMatch: isMetaOnlyMatch(entry, b) });
        } else if (filterDependsOnMeta) {
          newFilterHit = true;
        }
      }

      // Only re-filter when an active metadata search/filter actually gained or lost matching items
      if (filterDependsOnMeta && (newFilterHit || activeFilter === "no_ai")) {
        const scrollTop = filesEl.scrollTop;
        renderFiles();
        filesEl.scrollTop = scrollTop;
      }
    } catch {
      // ignore transient error
    }
  }

  function isMetaOnlyMatch(entry, badgeInfo) {
    const q = searchQuery.trim().toLowerCase();
    if (!q || entry.isDir || searchScope === "name") return false;
    const terms = q.split(/\s+/).filter(Boolean);
    if (!terms.length) return false;
    const lowName = entry.name.toLowerCase();
    const lowMeta = badgeInfo?.searchText || "";
    const inNameAll = terms.every((t) => lowName.includes(t));
    if (inNameAll) return false;
    const combined = searchScope === "meta" ? lowMeta : `${lowName} ${lowMeta}`;
    return terms.every((t) => combined.includes(t)) && terms.some((t) => lowMeta.includes(t));
  }

  // ── Filter, Sort & Render ──
  function computeVisible() {
    let list = rawEntries.filter((e) => e.isDir || e.isMedia);
    if (appState.groupSeq) {
      list = foldSequences(list);
    }

    const q = searchQuery.trim().toLowerCase();
    // Support multi-word AND search (e.g. "vividia sunrise" matches files containing BOTH words!)
    const terms = q ? q.split(/\s+/).filter(Boolean) : [];

    list = list.filter((e) => {
      if (e.isDir) {
        if (activeFilter !== "all" || searchScope === "meta") return false;
        if (!terms.length) return true;
        const lowName = e.name.toLowerCase();
        return terms.every((t) => lowName.includes(t));
      }
      const b = badgeMap.get(e.path);
      if (activeFilter === "image" && e.kind !== "image") return false;
      if (activeFilter === "video" && e.kind !== "video") return false;
      if (activeFilter === "audio" && e.kind !== "audio") return false;
      if (activeFilter === "model3d" && e.kind !== "model3d") return false;
      if (activeFilter === "has_ai" && !b?.hasAi) return false;
      if (activeFilter === "no_ai" && b?.hasAi) return false;
      if (activeFilter === "watermark" && !(b?.hasWatermarkWarning || b?.hasC2pa)) return false;

      if (terms.length) {
        const lowName = e.name.toLowerCase();
        const lowMeta = b?.searchText || "";
        if (searchScope === "name") {
          return terms.every((t) => lowName.includes(t));
        }
        if (searchScope === "meta") {
          return terms.every((t) => lowMeta.includes(t));
        }
        const combined = `${lowName} ${lowMeta}`;
        return terms.every((t) => combined.includes(t));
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
    cardViewportObserver.disconnect();
    domByPath.clear();
    viewportPaths.clear();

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

    const upTarget = parentDir(appState.cwd);
    const showParentEntry = Boolean(upTarget && !searchQuery.trim() && activeFilter === "all");

    if (!visibleEntries.length && !showParentEntry) {
      filesEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-icon" }, "📂"),
          h(
            "div",
            { class: "empty-title" },
            searchQuery || activeFilter !== "all" ? "No matching media" : "No media files in this folder",
          ),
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
                    searchScope = "both";
                    searchScopeSelect.value = "both";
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
      if (showParentEntry) {
        wrap.appendChild(buildParentRow(upTarget, () => goUp()));
      }
      for (const entry of visibleEntries) {
        const badgeInfo = badgeMap.get(entry.path);
        const row = buildListRow(entry, {
          selected,
          badgeInfo,
          isMetaMatch: isMetaOnlyMatch(entry, badgeInfo),
          observeImg,
          handlers,
        });
        domByPath.set(entry.path, row);
        if (!entry.isDir) cardViewportObserver.observe(row);
        wrap.appendChild(row);
      }
      filesEl.appendChild(wrap);
    } else {
      const grid = h("div", { class: "file-grid" });
      const thumbWidth = Math.max(220, Math.min(480, Math.round((appState.thumbSize || 164) * 1.6)));
      if (showParentEntry) {
        grid.appendChild(buildParentCard(upTarget, () => goUp()));
      }
      for (const entry of visibleEntries) {
        const badgeInfo = badgeMap.get(entry.path);
        const card = buildGridCard(entry, {
          selected,
          badgeInfo,
          isMetaMatch: isMetaOnlyMatch(entry, badgeInfo),
          thumbWidth,
          observeImg,
          handlers,
        });
        domByPath.set(entry.path, card);
        if (!entry.isDir) cardViewportObserver.observe(card);
        grid.appendChild(card);
      }
      filesEl.appendChild(grid);
    }

    renderFooter();
  }

  function renderFooter() {
    clear(footerEl);
    const mediaCount = visibleEntries.filter((e) => !e.isDir).length;
    const selCount = selected.size;
    const nodes = [
      h("span", {}, `${mediaCount} media${mediaCount === 1 ? "" : " files"}`),
      listingTruncated ? h("span", { title: "Recursive listing capped at 8,000 files for performance" }, "· limit 8,000 reached") : null,
      selCount ? h("span", {}, `· ${selCount} selected`) : null,
      scanningProgress ? h("span", { class: "scan-progress" }, scanningProgress) : null,
    ].filter(Boolean);
    footerEl.append(...nodes);
  }

  // ── Selection & Fast Arrow Navigation ──
  function selectedMediaEntries() {
    return visibleEntries.filter((e) => !e.isDir && selected.has(e.path));
  }

  function updateSelectionClasses() {
    for (const [p, node] of domByPath) {
      node.classList.toggle("selected", selected.has(p));
    }
    renderFooter();
  }

  function scrollIntoViewIfNeeded(path) {
    const el = domByPath.get(path);
    if (el) el.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function selectSingle(entry, { focusList = true, scrollIntoView = false } = {}) {
    selected.clear();
    selected.add(entry.path);
    primaryPath = entry.path;
    lastAnchorIndex = visibleEntries.findIndex((e) => e.path === entry.path);
    updateSelectionClasses();
    if (scrollIntoView) scrollIntoViewIfNeeded(entry.path);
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
    selectSingle(visibleEntries[cur], { scrollIntoView: true });
  }

  function goUp() {
    const up = parentDir(appState.cwd);
    if (up) navigate(up, true);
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

  function expandEntryPaths(list) {
    const out = [];
    for (const e of list) {
      if (e.isSeq && e.seqMembers?.length) out.push(...e.seqMembers);
      else out.push(e.path);
    }
    return out;
  }

  async function moveSelected() {
    const list = selectedMediaEntries();
    if (!list.length) return;
    const paths = expandEntryPaths(list);
    const dst = await invoke("pick_folder", {
      initial: appState.cwd,
      title: `Move ${paths.length} file${paths.length > 1 ? "s" : ""} to…`,
    });
    if (!dst) return;
    try {
      const res = await invoke("move_files", {
        paths,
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
    const paths = expandEntryPaths(list);
    const ok = await showConfirmModal({
      title: "Move to Recycle Bin",
      message:
        paths.length === 1
          ? `Move "${list[0].name}" to the Windows Recycle Bin?`
          : `Move ${paths.length} selected files to the Windows Recycle Bin?`,
      confirmLabel: "Move to Recycle Bin",
      danger: true,
    });
    if (!ok) return;

    const curIdx = visibleEntries.findIndex((e) => e.path === primaryPath);
    try {
      const res = await invoke("trash_files", { paths });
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

  // Smart live folder watcher: only repaints if actual files/sizes/mtimes changed in the current folder!
  let watchTimer = 0;
  listen("folder-changed", (ev) => {
    if (!appState.cwd) return;
    if (ev?.payload && !samePath(ev.payload, appState.cwd)) return;
    clearTimeout(watchTimer);
    watchTimer = setTimeout(() => {
      navigate(appState.cwd, false, { preserveSelection: true, onlyIfChanged: true });
    }, 300);
  });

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
    let opened = false;
    if (appState.cwd) {
      opened = await navigate(appState.cwd, true);
    }
    if (!opened && quickAccess.length) {
      const pics = quickAccess.find(([l]) => l === "Pictures") || quickAccess[0];
      if (pics) {
        if (appState.cwd && !samePath(appState.cwd, pics[1])) {
          showToast("Previous folder not found — opened default folder", "info");
        }
        opened = await navigate(pics[1], true);
      }
    }
    if (!opened) {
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
    goUp,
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
        if (visibleEntries.length) selectSingle(visibleEntries[0], { scrollIntoView: true });
      } else if (key === "End") {
        if (visibleEntries.length) selectSingle(visibleEntries[visibleEntries.length - 1], { scrollIntoView: true });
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
    clearBadgeCache: () => badgeMap.clear(),
  };
}
