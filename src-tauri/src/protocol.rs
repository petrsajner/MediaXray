use crate::ffmpeg::{build_playback_proxy, extract_jpeg_frame, ffprobe_duration};
use crate::formats::{
    classify_ext, ext_lower, is_rust_image_decodable, is_webview_native_image, mime_for_ext,
    MediaKind,
};
use crate::metadata::MetadataCacheState;
use image::{DynamicImage, ImageDecoder, ImageReader};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, Manager, State, UriSchemeResponder};
use tokio::sync::Semaphore;

/// Bound heavy thumbnail/preview decode concurrency so opening a 1000-file folder never starves UI or inspect_file.
static DECODE_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
static PROTO_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static DURATION_CACHE: OnceLock<Mutex<HashMap<(String, String), f64>>> = OnceLock::new();

fn decode_semaphore() -> &'static Arc<Semaphore> {
    DECODE_SEM.get_or_init(|| Arc::new(Semaphore::new(6)))
}

fn duration_cache() -> &'static Mutex<HashMap<(String, String), f64>> {
    DURATION_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_video_duration(path: &Path, mtime: &str) -> f64 {
    let key = (path.to_string_lossy().to_string(), mtime.to_string());
    if let Ok(g) = duration_cache().lock() {
        if let Some(&dur) = g.get(&key) {
            return dur;
        }
    }
    let dur = ffprobe_duration(path).unwrap_or(0.0);
    if let Ok(mut g) = duration_cache().lock() {
        if g.len() > 500 {
            g.clear();
        }
        g.insert(key, dur);
    }
    dur
}

fn write_cache_file(cf: &Path, bytes: &[u8]) {
    let seq = PROTO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cf.with_extension(format!("jpg.{}.{}.tmp", std::process::id(), seq));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, cf).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Properly parse query string using `url::form_urlencoded::parse` (handles `+` as space, `%20` as space, `%2B` as `+`, UTF-8 diacritics, `#`, `&`).
pub fn parse_query(uri: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some((_, q)) = uri.split_once('?') else {
        return map;
    };
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        map.insert(k.into_owned(), v.into_owned());
    }
    map
}

fn cache_dir(app: &AppHandle, sub: &str) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join(sub);
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn cache_key(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn error_response(status: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(msg.as_bytes().to_vec())
        .unwrap()
}

fn bytes_response(mime: &str, body: Vec<u8>, cache_control: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body)
        .unwrap()
}

/// Detect real image MIME from file header bytes so mismatched extensions (e.g. JPEG saved as .png) still render in WebView2.
fn sniff_image_mime(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 8 && head[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if head.len() >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
        return Some("image/jpeg");
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.len() >= 6 && (head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if head.len() >= 2 && &head[0..2] == b"BM" {
        return Some("image/bmp");
    }
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start_matches('\u{FEFF}').trim_start();
    if trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") {
        return Some("image/svg+xml");
    }
    None
}

/// Serve a local file with full HTTP Range (`206 Partial Content`) support for instant video/audio scrubbing.
fn serve_file_with_range(path: &Path, range_header: Option<&str>) -> Response<Vec<u8>> {
    let ext = ext_lower(path);
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return error_response(StatusCode::NOT_FOUND, &format!("Cannot open file: {e}")),
    };
    let total = match file.metadata() {
        Ok(m) => m.len(),
        Err(e) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    let mut head = [0u8; 32];
    let n_head = file.read(&mut head).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(0));
    let mime = if classify_ext(&ext) == MediaKind::Image {
        sniff_image_mime(&head[..n_head]).unwrap_or_else(|| mime_for_ext(&ext))
    } else {
        mime_for_ext(&ext)
    };

    if let Some(range) = range_header {
        if let Some(spec) = range.strip_prefix("bytes=") {
            let first_range = spec.split(',').next().unwrap_or("").trim();
            if let Some((start_s, end_s)) = first_range.split_once('-') {
                let start: u64 = if start_s.is_empty() {
                    let suffix: u64 = end_s.parse().unwrap_or(0);
                    total.saturating_sub(suffix)
                } else {
                    start_s.parse().unwrap_or(0)
                };
                if start >= total {
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                        .body(Vec::new())
                        .unwrap();
                }
                const MAX_CHUNK: u64 = 4 * 1024 * 1024;
                let requested_end = if end_s.is_empty() {
                    (start + MAX_CHUNK - 1).min(total - 1)
                } else {
                    end_s.parse::<u64>().unwrap_or(total - 1).min(total - 1)
                };
                let end = requested_end.min(start + MAX_CHUNK - 1).max(start);
                let len = (end - start + 1) as usize;

                if file.seek(SeekFrom::Start(start)).is_err() {
                    return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Seek failed");
                }
                let mut buf = vec![0u8; len];
                let mut read_total = 0;
                while read_total < len {
                    match file.read(&mut buf[read_total..]) {
                        Ok(0) => break,
                        Ok(n) => read_total += n,
                        Err(e) => {
                            return error_response(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                &format!("Read failed: {e}"),
                            )
                        }
                    }
                }
                buf.truncate(read_total);
                let actual_end = start + read_total.saturating_sub(1) as u64;
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, mime)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{actual_end}/{total}"),
                    )
                    .header(header::CONTENT_LENGTH, buf.len().to_string())
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(buf)
                    .unwrap();
            }
        }
    }

    let mut buf = Vec::with_capacity(total.min(64 * 1024 * 1024) as usize);
    if let Err(e) = file.read_to_end(&mut buf) {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, &format!("Read failed: {e}"));
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, buf.len().to_string())
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(buf)
        .unwrap()
}

pub fn generate_rust_image_jpeg(path: &Path, max_dim: u32) -> Result<Vec<u8>, String> {
    let mut decoder = ImageReader::open(path)
        .map_err(|e| format!("open image: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("guess image format: {e}"))?
        .into_decoder()
        .map_err(|e| format!("init image decoder: {e}"))?;

    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| format!("decode image: {e}"))?;
    img.apply_orientation(orientation);

    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.thumbnail(max_dim, max_dim)
    } else {
        img
    };

    let rgb = resized.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 84);
    enc.encode_image(&rgb)
        .map_err(|e| format!("encode thumb jpeg: {e}"))?;
    Ok(out.into_inner())
}

/// Pure function to generate thumbnail bytes for ANY supported image or video format (also called by our automated format test matrix!).
pub fn generate_thumbnail_bytes(path: &Path, max_dim: u32) -> Result<(&'static str, Vec<u8>), String> {
    let ext = ext_lower(path);
    let kind = classify_ext(&ext);

    if ext == "svg" {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        return Ok(("image/svg+xml", bytes));
    }

    let dim = max_dim.clamp(96, 640);
    let generated = match kind {
        MediaKind::Image => {
            if is_rust_image_decodable(&ext) {
                generate_rust_image_jpeg(path, dim)
                    .or_else(|_| extract_jpeg_frame(path, None, dim, ext == "exr"))
            } else {
                extract_jpeg_frame(path, None, dim, ext == "exr")
            }
        }
        MediaKind::Video => extract_jpeg_frame(path, None, dim, false),
        _ => return Err("No visual thumbnail for this format".to_string()),
    }?;
    Ok(("image/jpeg", generated))
}

async fn serve_thumb(app: AppHandle, path: PathBuf, mtime: String, max_dim: u32) -> Response<Vec<u8>> {
    let ext = ext_lower(&path);
    if ext == "svg" {
        return tauri::async_runtime::spawn_blocking(move || match std::fs::read(&path) {
            Ok(bytes) => bytes_response("image/svg+xml", bytes, "public, max-age=86400"),
            Err(e) => error_response(StatusCode::NOT_FOUND, &e.to_string()),
        })
        .await
        .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()));
    }

    let dim = max_dim.clamp(96, 640);
    let key = cache_key(&[&path.to_string_lossy(), &mtime, &dim.to_string(), "thumb_v2"]);
    let cached_file = cache_dir(&app, "thumbs").map(|d| d.join(format!("{key}.jpg")));

    // Instant zero-semaphore disk cache hit!
    if let Some(cf) = cached_file.clone() {
        let hit = tauri::async_runtime::spawn_blocking(move || std::fs::read(&cf).ok())
            .await
            .ok()
            .flatten();
        if let Some(bytes) = hit {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

    // Acquire decode semaphore ASYNC before claiming a blocking OS thread
    let _permit = decode_semaphore().acquire().await.ok();
    tauri::async_runtime::spawn_blocking(move || match generate_thumbnail_bytes(&path, dim) {
        Ok((mime, bytes)) => {
            if mime == "image/jpeg" {
                if let Some(ref cf) = cached_file {
                    write_cache_file(cf, &bytes);
                }
            }
            bytes_response(mime, bytes, "public, max-age=86400")
        }
        Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
    })
    .await
    .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}

async fn serve_scrub(
    app: AppHandle,
    path: PathBuf,
    mtime: String,
    slot: u32,
    total_slots: u32,
) -> Response<Vec<u8>> {
    let total = total_slots.clamp(2, 16);
    let idx = slot.min(total - 1);
    let key = cache_key(&[
        &path.to_string_lossy(),
        &mtime,
        &format!("scrub-{idx}-{total}"),
    ]);
    let cached_file = cache_dir(&app, "scrub").map(|d| d.join(format!("{key}.jpg")));

    if let Some(cf) = cached_file.clone() {
        let hit = tauri::async_runtime::spawn_blocking(move || std::fs::read(&cf).ok())
            .await
            .ok()
            .flatten();
        if let Some(bytes) = hit {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

    let _permit = decode_semaphore().acquire().await.ok();
    tauri::async_runtime::spawn_blocking(move || {
        let dur = cached_video_duration(&path, &mtime);
        let seek = if dur > 0.2 {
            let frac = (idx as f64 + 0.5) / (total as f64);
            Some((dur * frac).min((dur - 0.05).max(0.0)))
        } else {
            None
        };

        match extract_jpeg_frame(&path, seek, 320, false) {
            Ok(bytes) => {
                if let Some(ref cf) = cached_file {
                    write_cache_file(cf, &bytes);
                }
                bytes_response("image/jpeg", bytes, "public, max-age=86400")
            }
            Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
        }
    })
    .await
    .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}

async fn serve_preview(app: AppHandle, path: PathBuf, mtime: String, max_dim: u32) -> Response<Vec<u8>> {
    let ext = ext_lower(&path);
    if is_webview_native_image(&ext) {
        return tauri::async_runtime::spawn_blocking(move || serve_file_with_range(&path, None))
            .await
            .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()));
    }

    let dim = max_dim.clamp(640, 2400);
    let key = cache_key(&[&path.to_string_lossy(), &mtime, &dim.to_string(), "preview_v2"]);
    let cached_file = cache_dir(&app, "previews").map(|d| d.join(format!("{key}.jpg")));

    if let Some(cf) = cached_file.clone() {
        let hit = tauri::async_runtime::spawn_blocking(move || std::fs::read(&cf).ok())
            .await
            .ok()
            .flatten();
        if let Some(bytes) = hit {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

    let _permit = decode_semaphore().acquire().await.ok();
    tauri::async_runtime::spawn_blocking(move || {
        let is_exr = ext == "exr";
        let res = if is_rust_image_decodable(&ext) && ext != "tif" && ext != "tiff" {
            generate_rust_image_jpeg(&path, dim)
                .or_else(|_| extract_jpeg_frame(&path, None, dim, is_exr))
        } else {
            extract_jpeg_frame(&path, None, dim, is_exr)
        };

        match res {
            Ok(bytes) => {
                if let Some(ref cf) = cached_file {
                    write_cache_file(cf, &bytes);
                }
                bytes_response("image/jpeg", bytes, "public, max-age=86400")
            }
            Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
        }
    })
    .await
    .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}

pub fn handle_media_protocol(
    app: AppHandle,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let uri = request.uri().to_string();
    let path_part = request.uri().path().to_string();
    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    tauri::async_runtime::spawn(async move {
        let params = parse_query(&uri);
        let Some(file_str) = params.get("path") else {
            responder.respond(error_response(StatusCode::BAD_REQUEST, "Missing path"));
            return;
        };
        let file_path = PathBuf::from(file_str);
        if !file_path.is_file() {
            responder.respond(error_response(
                StatusCode::NOT_FOUND,
                &format!("File not found: {}", file_path.display()),
            ));
            return;
        }
        let mtime = params.get("mtime").cloned().unwrap_or_else(|| "0".to_string());

        let resp = match path_part.as_str() {
            "/file" => tauri::async_runtime::spawn_blocking(move || {
                serve_file_with_range(&file_path, range_header.as_deref())
            })
            .await
            .unwrap_or_else(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())),
            "/thumb" => {
                let w = params
                    .get("w")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(320);
                serve_thumb(app, file_path, mtime, w).await
            }
            "/scrub" => {
                let slot = params
                    .get("slot")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let total = params
                    .get("total")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(8);
                serve_scrub(app, file_path, mtime, slot, total).await
            }
            "/preview" => {
                let w = params
                    .get("w")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1600);
                serve_preview(app, file_path, mtime, w).await
            }
            _ => error_response(StatusCode::NOT_FOUND, "Unknown endpoint"),
        };

        responder.respond(resp);
    });
}

fn proxy_file_for(app: &AppHandle, path: &str, mtime: &str) -> Option<PathBuf> {
    let dir = cache_dir(app, "play_proxy")?;
    let key = cache_key(&[path, mtime, "proxy_h264_v1"]);
    Some(dir.join(format!("{key}.mp4")))
}

/// Instant check: returns cached playback proxy path if already built on disk.
#[tauri::command]
pub fn check_video_proxy(app: AppHandle, path: String, mtime: u64) -> Option<String> {
    let f = proxy_file_for(&app, &path, &mtime.to_string())?;
    if f.is_file() && f.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        Some(f.to_string_lossy().to_string())
    } else {
        None
    }
}

/// Build (or return cached) H.264/MP4 playback proxy for ProRes / DNxHR / MKV / AVI / unplayable codecs.
#[tauri::command]
pub async fn prepare_video_proxy(
    app: AppHandle,
    path: String,
    mtime: u64,
) -> Result<String, String> {
    let dst = proxy_file_for(&app, &path, &mtime.to_string())
        .ok_or_else(|| "Unable to resolve cache directory".to_string())?;
    if dst.is_file() && dst.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dst.to_string_lossy().to_string());
    }
    let src = PathBuf::from(&path);
    if !src.is_file() {
        return Err(format!("Video file not found: {path}"));
    }
    let dst_clone = dst.clone();
    tauri::async_runtime::spawn_blocking(move || build_playback_proxy(&src, &dst_clone))
        .await
        .map_err(|e| format!("prepare_video_proxy task failed: {e}"))??;

    Ok(dst.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn clear_media_cache(
    app: AppHandle,
    cache: State<'_, MetadataCacheState>,
) -> Result<u64, String> {
    cache.clear_all();
    if let Ok(mut g) = duration_cache().lock() {
        g.clear();
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut freed = 0u64;
        if let Ok(base) = app.path().app_cache_dir() {
            for sub in ["thumbs", "scrub", "previews", "folder_meta", "play_proxy"] {
                let d = base.join(sub);
                if let Ok(rd) = std::fs::read_dir(&d) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if let Ok(m) = p.metadata() {
                            if m.is_file() {
                                freed += m.len();
                                let _ = std::fs::remove_file(&p);
                            }
                        }
                    }
                }
            }
        }
        freed
    })
    .await
    .map_err(|e| format!("clear_media_cache failed: {e}"))
}
