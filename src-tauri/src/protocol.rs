use crate::ffmpeg::{extract_jpeg_frame, ffprobe_duration};
use crate::formats::{
    classify_ext, ext_lower, is_rust_image_decodable, is_webview_native_image, mime_for_ext,
    MediaKind,
};
use image::ImageReader;
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, Manager, UriSchemeResponder};

fn parse_query(uri: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some((_, q)) = uri.split_once('?') else {
        return map;
    };
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let dk = percent_decode_str(k).decode_utf8_lossy().to_string();
            let dv = percent_decode_str(v).decode_utf8_lossy().to_string();
            map.insert(dk, dv);
        }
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

/// Serve a local file with full HTTP Range (`206 Partial Content`) support for instant video/audio scrubbing.
fn serve_file_with_range(path: &Path, range_header: Option<&str>) -> Response<Vec<u8>> {
    let ext = ext_lower(path);
    let mime = mime_for_ext(&ext);

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return error_response(StatusCode::NOT_FOUND, &format!("Cannot open file: {e}")),
    };
    let total = match file.metadata() {
        Ok(m) => m.len(),
        Err(e) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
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
                // Cap single chunk to 4 MB so seeking a multi-GB ProRes/MP4 stays snappy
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

    // No range header: serve full file (cap sanity for huge files -> 206 or direct read)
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

fn generate_rust_image_jpeg(path: &Path, max_dim: u32) -> Result<Vec<u8>, String> {
    let img = ImageReader::open(path)
        .map_err(|e| format!("open image: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("guess image format: {e}"))?
        .decode()
        .map_err(|e| format!("decode image: {e}"))?;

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

fn serve_thumb(app: &AppHandle, path: &Path, mtime: &str, max_dim: u32) -> Response<Vec<u8>> {
    let ext = ext_lower(path);
    let kind = classify_ext(&ext);

    // SVG renders crisp natively — serve directly
    if ext == "svg" {
        return match std::fs::read(path) {
            Ok(bytes) => bytes_response("image/svg+xml", bytes, "public, max-age=86400"),
            Err(e) => error_response(StatusCode::NOT_FOUND, &e.to_string()),
        };
    }

    let dim = max_dim.clamp(96, 640);
    let key = cache_key(&[&path.to_string_lossy(), mtime, &dim.to_string(), "thumb"]);
    let cached_file = cache_dir(app, "thumbs").map(|d| d.join(format!("{key}.jpg")));

    if let Some(ref cf) = cached_file {
        if let Ok(bytes) = std::fs::read(cf) {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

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
        _ => return error_response(StatusCode::NOT_FOUND, "No visual thumbnail for this format"),
    };

    match generated {
        Ok(bytes) => {
            if let Some(ref cf) = cached_file {
                let tmp = cf.with_extension("jpg.tmp");
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, cf);
                }
            }
            bytes_response("image/jpeg", bytes, "public, max-age=86400")
        }
        Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
    }
}

fn serve_scrub(
    app: &AppHandle,
    path: &Path,
    mtime: &str,
    slot: u32,
    total_slots: u32,
) -> Response<Vec<u8>> {
    let total = total_slots.clamp(2, 16);
    let idx = slot.min(total - 1);
    let key = cache_key(&[
        &path.to_string_lossy(),
        mtime,
        &format!("scrub-{idx}-{total}"),
    ]);
    let cached_file = cache_dir(app, "scrub").map(|d| d.join(format!("{key}.jpg")));

    if let Some(ref cf) = cached_file {
        if let Ok(bytes) = std::fs::read(cf) {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

    let dur = ffprobe_duration(path).unwrap_or(0.0);
    let seek = if dur > 0.2 {
        let frac = (idx as f64 + 0.5) / (total as f64);
        Some((dur * frac).min((dur - 0.05).max(0.0)))
    } else {
        None
    };

    match extract_jpeg_frame(path, seek, 320, false) {
        Ok(bytes) => {
            if let Some(ref cf) = cached_file {
                let tmp = cf.with_extension("jpg.tmp");
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, cf);
                }
            }
            bytes_response("image/jpeg", bytes, "public, max-age=86400")
        }
        Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
    }
}

fn serve_preview(app: &AppHandle, path: &Path, mtime: &str, max_dim: u32) -> Response<Vec<u8>> {
    let ext = ext_lower(path);
    if is_webview_native_image(&ext) {
        return serve_file_with_range(path, None);
    }

    let dim = max_dim.clamp(640, 2400);
    let key = cache_key(&[&path.to_string_lossy(), mtime, &dim.to_string(), "preview"]);
    let cached_file = cache_dir(app, "previews").map(|d| d.join(format!("{key}.jpg")));

    if let Some(ref cf) = cached_file {
        if let Ok(bytes) = std::fs::read(cf) {
            if !bytes.is_empty() {
                return bytes_response("image/jpeg", bytes, "public, max-age=86400");
            }
        }
    }

    let is_exr = ext == "exr";
    let res = if is_rust_image_decodable(&ext) && ext != "tif" && ext != "tiff" {
        generate_rust_image_jpeg(path, dim)
            .or_else(|_| extract_jpeg_frame(path, None, dim, is_exr))
    } else {
        extract_jpeg_frame(path, None, dim, is_exr)
    };

    match res {
        Ok(bytes) => {
            if let Some(ref cf) = cached_file {
                let tmp = cf.with_extension("jpg.tmp");
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, cf);
                }
            }
            bytes_response("image/jpeg", bytes, "public, max-age=86400")
        }
        Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, &e),
    }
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

    tauri::async_runtime::spawn_blocking(move || {
        let params = parse_query(&uri);
        let Some(file_str) = params.get("path") else {
            responder.respond(error_response(StatusCode::BAD_REQUEST, "Missing path"));
            return;
        };
        let file_path = PathBuf::from(file_str);
        if !file_path.is_file() {
            responder.respond(error_response(StatusCode::NOT_FOUND, "File not found"));
            return;
        }
        let mtime = params.get("mtime").map(|s| s.as_str()).unwrap_or("0");

        let resp = match path_part.as_str() {
            "/file" => serve_file_with_range(&file_path, range_header.as_deref()),
            "/thumb" => {
                let w = params
                    .get("w")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(320);
                serve_thumb(&app, &file_path, mtime, w)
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
                serve_scrub(&app, &file_path, mtime, slot, total)
            }
            "/preview" => {
                let w = params
                    .get("w")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1600);
                serve_preview(&app, &file_path, mtime, w)
            }
            _ => error_response(StatusCode::NOT_FOUND, "Unknown endpoint"),
        };

        responder.respond(resp);
    });
}

#[tauri::command]
pub async fn clear_media_cache(app: AppHandle) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut freed = 0u64;
        if let Ok(base) = app.path().app_cache_dir() {
            for sub in ["thumbs", "scrub", "previews"] {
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
