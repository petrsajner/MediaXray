// Right-bottom 3-Tab Metadata Inspector: Overview | All & Raw | Edit & Clean.
// Active tab sticks while rapidly clicking/arrowing through files!

import { clear, copyToClipboard, h } from "./dom.js";
import { badgeClass, fmtBytes, fmtDate, fmtDuration } from "./format.js";
import { invoke } from "./ipc.js";
import { renderJsonTree } from "./jsonView.js";
import { showConfirmModal, showToast } from "./modal.js";

const TABS = [
  ["overview", "Overview"],
  ["raw", "All & Raw"],
  ["edit", "Edit & Clean"],
];

export function createInspector(rootEl, { callbacks }) {
  let activeTab = "overview";
  let currentEntry = null;
  let currentMeta = null;
  let currentSelection = [];
  let loading = false;
  let rawFilter = "";
  let cleanMode = "bare"; // "bare" | "keep_xmp"
  let cleanOverwrite = false;
  let editOverwrite = false;
  let editCustomRows = [];

  clear(rootEl);
  const tabBar = h("div", { class: "tab-bar", role: "tablist" });
  const bodyEl = h("div", { class: "inspector-body" });
  rootEl.append(tabBar, bodyEl);

  function renderTabs() {
    clear(tabBar);
    for (const [id, label] of TABS) {
      tabBar.appendChild(
        h(
          "button",
          {
            class: `tab-btn${activeTab === id ? " active" : ""}`,
            type: "button",
            role: "tab",
            "aria-selected": activeTab === id ? "true" : "false",
            onclick: () => {
              activeTab = id;
              renderTabs();
              renderBody();
            },
          },
          label,
        ),
      );
    }

    const exportList = currentSelection.length ? currentSelection : currentEntry ? [currentEntry] : [];
    const right = h("div", { class: "tab-bar-right" });
    if (exportList.length) {
      right.append(
        h(
          "button",
          {
            class: "btn btn-sm",
            type: "button",
            title: "Export metadata as JSON",
            onclick: () => callbacks.onExportBatch?.("json", exportList),
          },
          "JSON",
        ),
        h(
          "button",
          {
            class: "btn btn-sm",
            type: "button",
            title: "Export metadata as TXT",
            onclick: () => callbacks.onExportBatch?.("txt", exportList),
          },
          "TXT",
        ),
      );
    }
    tabBar.appendChild(right);
  }

  function renderBody() {
    clear(bodyEl);
    if (!currentEntry) {
      bodyEl.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-title" }, "Select a media file to inspect its metadata"),
          h("div", {}, "Supports Vividia & GIS Studio XMP/IPTC, ComfyUI, A1111/Forge, InvokeAI, NovelAI, EXIF, EXR, PSD, GLB, C2PA & SynthID detection."),
        ),
      );
      return;
    }
    if (loading && !currentMeta) {
      bodyEl.appendChild(
        h("div", { class: "empty-state" }, h("div", { class: "empty-title" }, "Reading metadata…")),
      );
      return;
    }
    if (!currentMeta) return;

    if (activeTab === "overview") renderOverview(currentMeta);
    else if (activeTab === "raw") renderRaw(currentMeta);
    else renderEditClean(currentMeta);
  }

  // ── TAB 1: OVERVIEW ──
  function renderOverview(meta) {
    const { ai, provenance, technical } = meta;

    // 1. Pixel Watermark Warning Banner (SynthID / c2pa.watermarked.unbound)
    if (provenance?.declaresPixelWatermark) {
      bodyEl.appendChild(
        h(
          "div",
          { class: "alert-banner alert-danger" },
          h(
            "div",
            {},
            h("div", { class: "alert-title" }, "⚠ Pixel Watermark Declared"),
            h(
              "div",
              { class: "alert-sub" },
              `Detected: ${provenance.watermarkMarkers.join(", ")}. Metadata stripping removes C2PA tags, but embedded pixel watermarks remain in image pixels.`,
            ),
          ),
          meta.supportsLosslessClean
            ? h(
                "button",
                {
                  class: "btn btn-sm btn-danger",
                  type: "button",
                  onclick: () => switchToTab("edit"),
                },
                "Clean…",
              )
            : null,
        ),
      );
    } else if (provenance?.hasC2pa || provenance?.providerLeaks?.length) {
      const details = [
        provenance.hasC2pa ? "C2PA Content Credentials" : null,
        provenance.c2paSummary?.length ? `Signals: ${provenance.c2paSummary.join(", ")}` : null,
        provenance.providerLeaks?.length ? `Provider tags: ${provenance.providerLeaks.join(", ")}` : null,
      ]
        .filter(Boolean)
        .join(" · ");
      bodyEl.appendChild(
        h(
          "div",
          { class: "alert-banner alert-warn" },
          h(
            "div",
            {},
            h("div", { class: "alert-title" }, "Content Credentials / Provider Metadata Present"),
            h("div", { class: "alert-sub" }, details),
          ),
          meta.supportsLosslessClean
            ? h(
                "button",
                {
                  class: "btn btn-sm",
                  type: "button",
                  onclick: () => switchToTab("edit"),
                },
                "Sanitize…",
              )
            : null,
        ),
      );
    }

    // 2. Source / Model Hero
    const hero = h("div", { class: "source-hero" });
    if (ai?.source) {
      hero.appendChild(
        h(
          "span",
          { class: `pill ${badgeClass(ai.source, provenance?.declaresPixelWatermark)}` },
          ai.source,
        ),
      );
    } else {
      hero.appendChild(h("span", { class: "pill pill-meta" }, "No AI Metadata"));
    }
    if (ai?.model) {
      const modelTxt = ai.modelVersion ? `${ai.model} (${ai.modelVersion})` : ai.model;
      hero.appendChild(h("span", { class: "source-model" }, modelTxt));
    }
    if (ai?.digitalSourceType) {
      hero.appendChild(
        h("span", { class: "source-sub", title: "IPTC DigitalSourceType" }, ai.digitalSourceType),
      );
    }
    if (ai?.documentId) {
      hero.appendChild(
        h("span", { class: "source-sub", title: "xmpMM:DocumentID" }, ai.documentId),
      );
    }
    bodyEl.appendChild(hero);

    // 3. Prompt Card
    if (ai?.prompt) {
      bodyEl.appendChild(
        buildTextCard("Prompt", ai.prompt, false),
      );
    }

    // 4. Negative Prompt Card
    if (ai?.negativePrompt) {
      bodyEl.appendChild(
        buildTextCard("Negative Prompt", ai.negativePrompt, true),
      );
    }

    // 5. Companion .txt Caption Sidecar
    if (meta.captionSidecar) {
      bodyEl.appendChild(
        buildTextCard("Caption Sidecar (.txt)", meta.captionSidecar, false),
      );
    }

    // 6. LoRAs
    if (ai?.loras?.length) {
      const loraWrap = h(
        "div",
        { class: "lora-list" },
        ...ai.loras.map((l) =>
          h(
            "span",
            {
              class: "lora-pill",
              title: "Click to copy LoRA",
              onclick: async () => {
                await copyToClipboard(l);
                showToast(`Copied "${l}"`, "ok");
              },
            },
            l,
          ),
        ),
      );
      bodyEl.appendChild(
        h(
          "div",
          { class: "meta-card" },
          h("div", { class: "meta-card-head" }, h("span", { class: "meta-card-title" }, `LoRAs (${ai.loras.length})`)),
          h("div", { class: "meta-card-body" }, loraWrap),
        ),
      );
    }

    // 7. Generation Parameters Grid
    if (ai?.params?.length) {
      bodyEl.appendChild(
        buildKvCard(
          "Generation Parameters",
          ai.params.map((p) => [p.key, p.value]),
        ),
      );
    }

    // 8. Technical Info Grid
    const techRows = [];
    if (technical.width && technical.height) {
      techRows.push(["Resolution", `${technical.width} × ${technical.height}`]);
    }
    techRows.push(["Format", technical.format]);
    techRows.push(["File Size", fmtBytes(technical.fileSize)]);
    if (technical.durationSecs) techRows.push(["Duration", `${technical.durationSecs.toFixed(2)} s (${fmtDuration(technical.durationSecs)})`]);
    if (technical.fps) techRows.push(["Frame Rate", `${technical.fps} fps`]);
    if (technical.videoCodec) techRows.push(["Video Codec", technical.videoCodec]);
    if (technical.audioCodec) techRows.push(["Audio", technical.audioCodec]);
    if (technical.pixelFormat) techRows.push(["Pixel Format", technical.pixelFormat]);
    if (technical.bitDepth) techRows.push(["Bit Depth", technical.bitDepth]);
    if (technical.bitrateKbps) techRows.push(["Bitrate", `${technical.bitrateKbps} kbps`]);
    if (technical.colorSpace) techRows.push(["Color", technical.colorSpace]);
    if (technical.colorChunks?.length) techRows.push(["Color/HDR", technical.colorChunks.join(", ")]);
    if (technical.hasAlpha) techRows.push(["Alpha", "Yes (Transparency)"]);
    if (technical.timecode) techRows.push(["Timecode", technical.timecode]);
    if (meta.exif?.GPSCoordinates) techRows.push(["GPS Location", meta.exif.GPSCoordinates]);
    techRows.push(["Modified", fmtDate(technical.modifiedMs)]);

    bodyEl.appendChild(buildKvCard("Technical Info", techRows));
  }

  function buildTextCard(title, text, isNegative) {
    return h(
      "div",
      { class: "meta-card" },
      h(
        "div",
        { class: "meta-card-head" },
        h("span", { class: "meta-card-title" }, title),
        h(
          "button",
          {
            class: "btn btn-sm",
            type: "button",
            onclick: async () => {
              await copyToClipboard(text);
              showToast(`${title} copied`, "ok");
            },
          },
          "Copy",
        ),
      ),
      h(
        "div",
        { class: "meta-card-body" },
        h("pre", { class: `prompt-box${isNegative ? " negative" : ""}` }, text),
      ),
    );
  }

  function buildKvCard(title, pairs) {
    return h(
      "div",
      { class: "meta-card" },
      h("div", { class: "meta-card-head" }, h("span", { class: "meta-card-title" }, title)),
      h(
        "div",
        { class: "meta-card-body" },
        h(
          "div",
          { class: "kv-grid" },
          ...pairs.map(([k, v]) =>
            h(
              "div",
              {
                class: "kv-tile",
                title: "Click to copy value",
                onclick: async () => {
                  await copyToClipboard(v);
                  showToast(`Copied ${k}: ${v}`, "ok");
                },
              },
              h("div", { class: "kv-k" }, k),
              h("div", { class: "kv-v" }, v),
            ),
          ),
        ),
      ),
    );
  }

  // ── TAB 2: ALL & RAW METADATA ──
  function renderRaw(meta) {
    const searchWrap = h(
      "div",
      { class: "search-wrap", style: { flex: "none" } },
      h("input", {
        class: "search-input",
        type: "text",
        value: rawFilter,
        placeholder: "Filter keys, values, or JSON nodes…",
        oninput: (e) => {
          rawFilter = e.target.value;
          paintRawSections(sectionsHost, meta);
        },
      }),
    );
    const sectionsHost = h("div", { style: { display: "flex", flexDirection: "column", gap: "10px" } });
    bodyEl.append(searchWrap, sectionsHost);
    paintRawSections(sectionsHost, meta);
  }

  function paintRawSections(host, meta) {
    clear(host);
    const q = rawFilter.trim().toLowerCase();
    let count = 0;

    // 1. ComfyUI Prompt JSON
    if (meta.ai?.comfyPromptJson) {
      count++;
      host.appendChild(
        buildJsonSection("ComfyUI Prompt Graph (JSON)", meta.ai.comfyPromptJson, "comfy_prompt.json", true, q),
      );
    }

    // 2. ComfyUI Workflow JSON
    if (meta.ai?.comfyWorkflowJson) {
      count++;
      host.appendChild(
        buildJsonSection("ComfyUI Workflow (JSON)", meta.ai.comfyWorkflowJson, "comfy_workflow.json", false, q),
      );
    }

    // 3. XMP / IPTC Properties + Raw XML
    if (meta.xmp) {
      const props = Object.entries(meta.xmp.properties || {}).map(([k, vals]) => [k, vals.join(", ")]);
      const filtered = filterPairs(props, q);
      if (filtered.length || !q) {
        count++;
        const sec = buildTableSection(`XMP / IPTC Properties (${filtered.length})`, filtered, true);
        const xmlDetails = h(
          "details",
          { style: { marginTop: "8px" } },
          h(
            "summary",
            { style: { cursor: "pointer", fontSize: "11.5px", color: "var(--muted)", marginBottom: "6px" } },
            "Show Raw XMP XML ",
            h(
              "button",
              {
                class: "btn btn-sm",
                type: "button",
                style: { marginLeft: "8px" },
                onclick: async (e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  await copyToClipboard(meta.xmp.rawXml);
                  showToast("Raw XMP XML copied", "ok");
                },
              },
              "Copy XML",
            ),
          ),
          h("pre", { class: "code-block" }, meta.xmp.rawXml),
        );
        sec.querySelector(".raw-section-body")?.appendChild(xmlDetails);
        host.appendChild(sec);
      }
    }

    // 4. PNG Text Chunks / Comments
    const textEntries = filterPairs(Object.entries(meta.textChunks || {}), q);
    if (textEntries.length) {
      count++;
      host.appendChild(buildTableSection(`Embedded Text Chunks / Comments (${textEntries.length})`, textEntries, true));
    }

    // 5. EXIF Tags
    const exifEntries = filterPairs(Object.entries(meta.exif || {}), q);
    if (exifEntries.length) {
      count++;
      host.appendChild(buildTableSection(`EXIF Tags (${exifEntries.length})`, exifEntries, true));
    }

    // 6. OpenEXR Header Attributes
    const exrEntries = filterPairs(Object.entries(meta.exrAttributes || {}), q);
    if (exrEntries.length) {
      count++;
      host.appendChild(buildTableSection(`OpenEXR Header Attributes (${exrEntries.length})`, exrEntries, true));
    }

    // 7. PSD Info
    const psdEntries = filterPairs(Object.entries(meta.psdInfo || {}), q);
    if (psdEntries.length) {
      count++;
      host.appendChild(buildTableSection(`Photoshop PSD Header (${psdEntries.length})`, psdEntries, true));
    }

    // 8. Container / FFprobe Tags
    const tagEntries = filterPairs(Object.entries(meta.containerTags || {}), q);
    if (tagEntries.length) {
      count++;
      host.appendChild(buildTableSection(`Container / Stream Tags (${tagEntries.length})`, tagEntries, true));
    }

    // 9. GLB / glTF JSON
    if (meta.glbJson) {
      count++;
      host.appendChild(
        buildJsonSection("glTF / GLB Asset JSON", meta.glbJson, `${meta.name}.gltf.json`, true, q),
      );
    }

    // 10. Full FFprobe Raw JSON
    if (meta.ffprobeRaw) {
      count++;
      host.appendChild(
        buildJsonSection("FFprobe Raw Inspection JSON", meta.ffprobeRaw, `${meta.name}.ffprobe.json`, false, q),
      );
    }

    // 11. File Structure (PNG chunks / JPEG segments / MP4 boxes)
    if (meta.structureNotes?.length) {
      const notes = q
        ? meta.structureNotes.filter((n) => n.toLowerCase().includes(q))
        : meta.structureNotes;
      if (notes.length) {
        count++;
        host.appendChild(
          h(
            "details",
            { class: "raw-section", open: false },
            h("summary", {}, `Container Structure (${notes.length} chunks/boxes)`),
            h("div", { class: "raw-section-body" }, h("pre", { class: "code-block" }, notes.join("\n"))),
          ),
        );
      }
    }

    if (!count) {
      host.appendChild(
        h(
          "div",
          { class: "empty-state" },
          h("div", { class: "empty-title" }, q ? "No matching metadata fields" : "No embedded metadata found in this file"),
        ),
      );
    }
  }

  function filterPairs(pairs, q) {
    if (!q) return pairs;
    return pairs.filter(
      ([k, v]) => k.toLowerCase().includes(q) || String(v).toLowerCase().includes(q),
    );
  }

  function buildTableSection(title, pairs, openByDefault) {
    const table = h(
      "table",
      { class: "raw-table" },
      ...pairs.map(([k, v]) =>
        h(
          "tr",
          {},
          h("td", { class: "raw-key" }, k),
          h("td", { class: "raw-val" }, v),
        ),
      ),
    );
    return h(
      "details",
      { class: "raw-section", open: openByDefault },
      h("summary", {}, title),
      h("div", { class: "raw-section-body" }, table),
    );
  }

  function buildJsonSection(title, jsonValue, defaultSaveName, openByDefault, filter) {
    let cachedStr = null;
    const getRawStr = () => {
      if (cachedStr === null) cachedStr = JSON.stringify(jsonValue, null, 2);
      return cachedStr;
    };
    return h(
      "details",
      { class: "raw-section", open: openByDefault },
      h(
        "summary",
        {},
        h("span", {}, title),
        h(
          "div",
          { style: { display: "flex", gap: "5px" } },
          h(
            "button",
            {
              class: "btn btn-sm",
              type: "button",
              onclick: async (e) => {
                e.preventDefault();
                e.stopPropagation();
                await copyToClipboard(getRawStr());
                showToast("JSON copied to clipboard", "ok");
              },
            },
            "Copy JSON",
          ),
          h(
            "button",
            {
              class: "btn btn-sm",
              type: "button",
              onclick: async (e) => {
                e.preventDefault();
                e.stopPropagation();
                const outPath = await invoke("pick_save_file", {
                  defaultName: defaultSaveName,
                  initialDir: null,
                  filterName: "JSON Files",
                  filterExts: ["json"],
                });
                if (!outPath) return;
                await invoke("save_text_file", { path: outPath, content: getRawStr() });
                showToast("JSON saved", "ok");
              },
            },
            "Save .json",
          ),
        ),
      ),
      h("div", { class: "raw-section-body" }, renderJsonTree(jsonValue, { filter, defaultExpandDepth: 2 })),
    );
  }

  function expandTargetPaths(list) {
    const out = [];
    for (const e of list) {
      if (e.isSeq && e.seqMembers?.length) out.push(...e.seqMembers);
      else out.push(e.path);
    }
    return out;
  }

  // ── TAB 3: EDIT & CLEAN (Lossless!) ──
  function renderEditClean(meta) {
    const targetList = currentSelection.length > 1 ? currentSelection : [currentEntry];
    const targetPaths = expandTargetPaths(targetList);
    const multi = targetPaths.length > 1;

    // Section A: Lossless Clean / Sanitize
    const cleanCard = h("div", { class: "meta-card" });
    cleanCard.appendChild(
      h(
        "div",
        { class: "meta-card-head" },
        h(
          "span",
          { class: "meta-card-title" },
          multi ? `Lossless Clean / Sanitize (${targetPaths.length} files)` : "Lossless Clean / Sanitize Metadata",
        ),
      ),
    );

    const cleanBody = h("div", { class: "meta-card-body" });
    if (!multi && !meta.supportsLosslessClean) {
      cleanBody.appendChild(
        h(
          "div",
          { style: { color: "var(--muted)", fontSize: "12px" } },
          `Lossless metadata cleaning is not supported for .${meta.ext} files yet.`,
        ),
      );
    } else {
      const bareRadio = h("input", { type: "radio", name: "clean-mode", checked: cleanMode === "bare" });
      const keepRadio = h("input", { type: "radio", name: "clean-mode", checked: cleanMode === "keep_xmp" });

      const cleanBtn = h(
        "button",
        {
          class: cleanOverwrite ? "btn btn-danger" : "btn btn-primary",
          type: "button",
          onclick: async () => {
            if (cleanOverwrite) {
              const ok = await showConfirmModal({
                title: "Overwrite Original File(s)?",
                message: `This will permanently strip metadata directly in ${targetPaths.length} original file${multi ? "s" : ""}. Continue?`,
                confirmLabel: "Overwrite Original",
                danger: true,
              });
              if (!ok) return;
            }
            cleanBtn.disabled = true;
            cleanBtn.textContent = "Cleaning…";
            try {
              const results = await invoke("clean_metadata_batch", {
                paths: targetPaths,
                mode: cleanMode,
                overwrite: cleanOverwrite,
              });
              let okCount = 0;
              let firstErr = "";
              for (const r of results) {
                if (r.Ok) okCount++;
                else if (r.Err && !firstErr) firstErr = r.Err;
              }
              if (firstErr) {
                showToast(`Cleaned ${okCount}/${targetPaths.length}. Error: ${firstErr}`, "warn", 5000);
              } else {
                showToast(
                  cleanOverwrite
                    ? `Cleaned ${okCount} file${okCount === 1 ? "" : "s"} in place`
                    : `Saved ${okCount} clean cop${okCount === 1 ? "y" : "ies"}`,
                  "ok",
                );
              }
              callbacks.onFilesMutated?.(targetPaths);
            } catch (err) {
              showToast(String(err), "err");
            } finally {
              renderBody();
            }
          },
        },
        "",
      );

      const cleanSafetyText = h("span", {}, "");
      const safetyRow = h(
        "div",
        { class: "safety-row" },
        h(
          "label",
          { class: "check-label" },
          h("input", {
            type: "checkbox",
            checked: cleanOverwrite,
            onchange: (e) => {
              cleanOverwrite = e.target.checked;
              syncCleanControls();
            },
          }),
          cleanSafetyText,
        ),
        cleanBtn,
      );

      const bareCard = h(
        "div",
        {
          class: "mode-card",
          onclick: () => {
            cleanMode = "bare";
            syncCleanControls();
          },
        },
        bareRadio,
        h(
          "div",
          {},
          h("div", { class: "mode-card-title" }, "Bare Clean (Strip All)"),
          h("div", { class: "mode-card-desc" }, "Removes AI prompts, XMP, EXIF, C2PA, comments & video timestamps. Keeps pixels, color/HDR, orientation & alpha."),
        ),
      );
      const keepCard = h(
        "div",
        {
          class: "mode-card",
          onclick: () => {
            cleanMode = "keep_xmp";
            syncCleanControls();
          },
        },
        keepRadio,
        h(
          "div",
          {},
          h("div", { class: "mode-card-title" }, "Sanitize Provider (Keep XMP)"),
          h("div", { class: "mode-card-desc" }, "Vividia whitelist mode: strips C2PA, provider leaks, EXIF & text chunks while preserving XMP."),
        ),
      );

      const syncCleanControls = () => {
        bareCard.classList.toggle("active", cleanMode === "bare");
        keepCard.classList.toggle("active", cleanMode === "keep_xmp");
        bareRadio.checked = cleanMode === "bare";
        keepRadio.checked = cleanMode === "keep_xmp";
        safetyRow.classList.toggle("warn-overwrite", cleanOverwrite);
        cleanSafetyText.textContent = cleanOverwrite
          ? "⚠ Overwrite original file(s) in place"
          : "Safe default: save new copy (check to overwrite original)";
        cleanBtn.className = cleanOverwrite ? "btn btn-danger" : "btn btn-primary";
        cleanBtn.textContent = multi
          ? `Clean ${targetPaths.length} Files`
          : cleanOverwrite
            ? "Clean & Overwrite Original"
            : `Save Clean Copy (${cleanMode === "keep_xmp" ? "_sanitized" : "_clean"})`;
      };
      syncCleanControls();

      const modeCards = h("div", { class: "mode-cards" }, bareCard, keepCard);
      cleanBody.append(modeCards, safetyRow);
    }
    cleanCard.appendChild(cleanBody);
    bodyEl.appendChild(cleanCard);

    // Section B: Lossless Metadata Editor (single file)
    if (!multi) {
      const editCard = h("div", { class: "meta-card" });
      editCard.appendChild(
        h(
          "div",
          { class: "meta-card-head" },
          h("span", { class: "meta-card-title" }, "Edit / Add Metadata (XMP + IPTC 2025.1 — Lossless)"),
        ),
      );

      const editBody = h("div", { class: "meta-card-body" });
      if (!meta.supportsLosslessEdit) {
        editBody.appendChild(
          h(
            "div",
            { style: { color: "var(--muted)", fontSize: "12px" } },
            `Lossless metadata editing is not supported for .${meta.ext} files yet.`,
          ),
        );
      } else {
        const creatorIn = h("input", {
          class: "form-input",
          type: "text",
          placeholder: "e.g. Vividia, GIS Studio, ComfyUI",
          value: meta.xmp?.creatorTool || meta.ai?.source || "",
        });
        const modelIn = h("input", {
          class: "form-input",
          type: "text",
          placeholder: "e.g. FLUX 3 Pro, Veo 3, Kling 2.1",
          value: meta.ai?.model || meta.xmp?.aiSystemUsed || "",
        });
        const verIn = h("input", {
          class: "form-input",
          type: "text",
          placeholder: "Optional variant/version",
          value: meta.ai?.modelVersion || meta.xmp?.aiSystemVersionUsed || "",
        });
        const dstVal = meta.ai?.digitalSourceType || "";
        const dstIn = h(
          "select",
          { class: "form-select" },
          h("option", { value: "", selected: !dstVal }, "(Unspecified)"),
          h(
            "option",
            { value: "trainedAlgorithmicMedia", selected: dstVal === "trainedAlgorithmicMedia" },
            "trainedAlgorithmicMedia (Generated)",
          ),
          h(
            "option",
            {
              value: "compositeWithTrainedAlgorithmicMedia",
              selected: dstVal === "compositeWithTrainedAlgorithmicMedia",
            },
            "compositeWithTrainedAlgorithmicMedia (Edited)",
          ),
          h(
            "option",
            { value: "digitalCreation", selected: dstVal === "digitalCreation" },
            "digitalCreation (Non-AI Digital)",
          ),
        );
        const promptIn = h("textarea", {
          class: "form-textarea",
          placeholder: "Positive prompt…",
          value: meta.ai?.prompt || "",
        });
        const negIn = h("textarea", {
          class: "form-textarea",
          style: { minHeight: "48px" },
          placeholder: "Negative prompt…",
          value: meta.ai?.negativePrompt || "",
        });
        const descIn = h("input", {
          class: "form-input",
          type: "text",
          placeholder: "Optional description / notes",
          value: meta.xmp?.properties?.["dc:description"]?.[0] || "",
        });
        const authorIn = h("input", {
          class: "form-input",
          type: "text",
          placeholder: "Optional creator / author",
          value: meta.xmp?.properties?.["dc:creator"]?.[0] || "",
        });

        const customWrap = h("div", {});
        const paintCustomRows = () => {
          clear(customWrap);
          editCustomRows.forEach((row, idx) => {
            customWrap.appendChild(
              h(
                "div",
                { class: "custom-row" },
                h("input", {
                  class: "form-input",
                  placeholder: "Key (e.g. Style, Seed)",
                  value: row[0],
                  oninput: (e) => {
                    row[0] = e.target.value;
                  },
                }),
                h("input", {
                  class: "form-input",
                  placeholder: "Value",
                  value: row[1],
                  oninput: (e) => {
                    row[1] = e.target.value;
                  },
                }),
                h(
                  "button",
                  {
                    class: "btn btn-sm btn-danger",
                    type: "button",
                    title: "Remove field",
                    onclick: () => {
                      editCustomRows.splice(idx, 1);
                      paintCustomRows();
                    },
                  },
                  "×",
                ),
              ),
            );
          });
        };
        paintCustomRows();

        const saveBtn = h(
          "button",
          {
            class: editOverwrite ? "btn btn-danger" : "btn btn-primary",
            type: "button",
            onclick: async () => {
              if (editOverwrite) {
                const ok = await showConfirmModal({
                  title: "Overwrite Original File?",
                  message: `Write updated XMP metadata directly into "${meta.name}"?`,
                  confirmLabel: "Overwrite",
                  danger: true,
                });
                if (!ok) return;
              }
              saveBtn.disabled = true;
              saveBtn.textContent = "Saving…";
              try {
                const payload = {
                  creatorTool: creatorIn.value.trim() || null,
                  aiSystem: modelIn.value.trim() || null,
                  aiVersion: verIn.value.trim() || null,
                  digitalSourceType: dstIn.value || null,
                  prompt: promptIn.value.trim() || null,
                  negativePrompt: negIn.value.trim() || null,
                  description: descIn.value.trim() || null,
                  author: authorIn.value.trim() || null,
                  customFields: editCustomRows.filter(([k, v]) => k.trim() && v.trim()),
                };
                const res = await invoke("edit_file_metadata", {
                  path: meta.path,
                  meta: payload,
                  overwrite: editOverwrite,
                });
                showToast(
                  res.overwritten ? "Metadata updated in place" : `Saved copy: ${res.outputPath.split(/[\\/]/).pop()}`,
                  "ok",
                );
                callbacks.onFilesMutated?.([meta.path]);
              } catch (err) {
                showToast(String(err), "err");
              } finally {
                renderBody();
              }
            },
          },
          editOverwrite ? "Save & Overwrite Original" : "Save Edited Copy (_edited)",
        );

        const editSafetyText = h("span", {}, "");
        const editSafety = h(
          "div",
          { class: "safety-row" },
          h(
            "label",
            { class: "check-label" },
            h("input", {
              type: "checkbox",
              checked: editOverwrite,
              onchange: (e) => {
                editOverwrite = e.target.checked;
                syncEditSafety();
              },
            }),
            editSafetyText,
          ),
          saveBtn,
        );
        const syncEditSafety = () => {
          editSafety.classList.toggle("warn-overwrite", editOverwrite);
          editSafetyText.textContent = editOverwrite
            ? "⚠ Overwrite original file in place"
            : "Safe default: save copy (_edited)";
          saveBtn.className = editOverwrite ? "btn btn-danger" : "btn btn-primary";
          saveBtn.textContent = editOverwrite ? "Save & Overwrite Original" : "Save Edited Copy (_edited)";
        };
        syncEditSafety();

        editBody.append(
          h(
            "div",
            { class: "form-grid" },
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "Creator Tool"), creatorIn),
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "AI System / Model"), modelIn),
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "Model Version / Variant"), verIn),
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "IPTC Digital Source Type"), dstIn),
            h("div", { class: "form-field full" }, h("label", { class: "form-label" }, "Prompt"), promptIn),
            h("div", { class: "form-field full" }, h("label", { class: "form-label" }, "Negative Prompt"), negIn),
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "Description"), descIn),
            h("div", { class: "form-field" }, h("label", { class: "form-label" }, "Author"), authorIn),
          ),
          h(
            "div",
            { style: { marginTop: "10px" } },
            h(
              "div",
              { style: { display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "6px" } },
              h("span", { class: "form-label" }, "Custom XMP Fields (vividia:*)"),
              h(
                "button",
                {
                  class: "btn btn-sm",
                  type: "button",
                  onclick: () => {
                    editCustomRows.push(["", ""]);
                    paintCustomRows();
                  },
                },
                "+ Add Field",
              ),
            ),
            customWrap,
          ),
          editSafety,
        );
      }
      editCard.appendChild(editBody);
      bodyEl.appendChild(editCard);
    }

    // Section C: Export Metadata
    bodyEl.appendChild(
      h(
        "div",
        { class: "meta-card" },
        h(
          "div",
          { class: "meta-card-head" },
          h("span", { class: "meta-card-title" }, multi ? `Export Metadata (${targetList.length} files)` : "Export Metadata"),
        ),
        h(
          "div",
          { class: "meta-card-body", style: { display: "flex", gap: "8px", flexWrap: "wrap" } },
          h(
            "button",
            { class: "btn", type: "button", onclick: () => callbacks.onExportBatch?.("json", targetList) },
            "Export .JSON",
          ),
          h(
            "button",
            { class: "btn", type: "button", onclick: () => callbacks.onExportBatch?.("txt", targetList) },
            "Export .TXT",
          ),
          h(
            "button",
            { class: "btn", type: "button", onclick: () => callbacks.onExportBatch?.("csv", targetList) },
            "Export .CSV",
          ),
        ),
      ),
    );
  }

  function switchToTab(id) {
    activeTab = id;
    renderTabs();
    renderBody();
  }

  renderTabs();
  renderBody();

  return {
    setLoading(entry, selection) {
      currentEntry = entry;
      currentSelection = selection || [];
      loading = Boolean(entry);
      renderTabs();
      renderBody();
    },
    update(entry, meta, selection) {
      if (entry?.path !== currentEntry?.path) {
        cleanOverwrite = false;
        editOverwrite = false;
      }
      currentEntry = entry;
      currentMeta = meta;
      currentSelection = selection || [];
      loading = false;
      editCustomRows = (meta?.xmp?.customParams || []).map(([k, v]) => [k, v]);
      renderTabs();
      renderBody();
    },
    switchToTab,
    getCurrentMeta: () => currentMeta,
  };
}
