# MediaXray

Fast local Windows desktop media browser, AI & VFX metadata X-ray inspector, and lossless metadata sanitizer/editor built with **Tauri 2 + Rust + Vanilla HTML/ESM/CSS**.

## Highlights

- **Forge-style Left Media Browser**
  - Resizable **Folder Tree** (*Quick Access*, *Favorites*, *Drives* with free space, lazy subfolder expansion).
  - **Thumbnail Grid & List** — both views display visible image & video first-frame thumbnails together with filenames, **hover-scrub** on videos, and color-coded metadata badges (`Vividia`, `GIS Studio`, `ComfyUI`, `A1111`, `C2PA`, `⚠ WM`, `EXR`, `PSD`, `3D`, `TXT`).
  - Instant search across **filenames AND embedded prompts / models / LoRAs / captions**, plus quick filter chips (`All`, `Images`, `Videos`, `Audio`, `3D`, `Has AI`, `No AI`, `⚠ Watermark / C2PA`).
  - Optional **Subfolders** recursive view and **Sequences** VFX grouping (**OFF by default** so numbered ComfyUI outputs stay separate).
  - **Live folder watcher** automatically reflects newly generated or modified files.
- **Right Preview + Fullscreen Lightbox**
  - Paused-on-frame-1 video player (`Space` plays/pauses) for zero-stutter arrow-key browsing, native `<audio>` playback, FFmpeg fallback for ProRes/EXR/DPX/PSD/MKV, and Fullscreen Lightbox with mouse-wheel zoom & drag-pan.
- **3-Tab Metadata Inspector** *(active tab stays sticky as you browse)*
  - **Overview:** Provenance & **SynthID / C2PA pixel watermark** alerts, extracted Prompt & Negative Prompt (selectable + 1-click Copy), `.txt` caption sidecars, LoRAs, structured parameters, and technical specs.
  - **All & Raw:** Searchable tables + collapsible interactive JSON tree (ComfyUI `prompt` & `workflow` with Copy & Save `.json`, XMP/IPTC XML, PNG chunks, EXIF, EXR attributes, PSD header, glTF/GLB JSON, FFprobe raw JSON).
  - **Edit & Clean (Lossless):**
    - **Bare Clean** (strips all descriptive metadata, C2PA, provider tags, QuickTime times while preserving pixels, color/HDR profiles `sRGB`/`iCCP`/`cICP`/`mDCv`/`cLLi`, EXIF orientation, timecode, and WebM/MKV `alpha_mode=1`).
    - **Sanitize Provider Only (Keep XMP)** — Vividia/GIS whitelist sanitizer keeping XMP.
    - **Edit / Add XMP + IPTC 2025.1** metadata without re-encoding.
    - Safe default saves `_clean` / `_sanitized` / `_edited` copy; explicit toggle to overwrite original.
    - Batch clean, batch export (`.json` / `.txt` / `.csv`), rename, move, and delete to Windows Recycle Bin.

## Supported Formats

- **Images:** `PNG`, `JPG/JPEG`, `WebP`, `GIF`, `SVG`, `AVIF`, `BMP`, `TIFF/TIF`, `PSD`, `EXR`, `DPX`, `TGA`, `HEIC/HEIF`, `JXL`
- **Videos:** `MP4`, `MOV` (incl. ProRes), `M4V`, `WebM` (incl. alpha transparency), `MKV`, `AVI`
- **Audio:** `WAV`, `MP3`, `M4A`, `AAC`, `FLAC`, `OGG`, `OPUS`
- **3D AI Models:** `GLB`, `GLTF` (embedded JSON/asset inspection)
- **Sidecars:** `.txt` caption files beside media

## Running & Building

```powershell
# Development mode (hot window)
npm run dev

# Build standalone Windows binary (without installer)
npx tauri build --no-bundle

# Run Rust tests
npm run test:rust
```

