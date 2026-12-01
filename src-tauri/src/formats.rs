use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Model3d,
    #[default]
    Other,
}

pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn classify_ext(ext: &str) -> MediaKind {
    match ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" | "bmp" | "tif" | "tiff"
        | "psd" | "exr" | "dpx" | "tga" | "heic" | "heif" | "jxl" | "ico" => MediaKind::Image,

        "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi" | "mts" | "m2ts" | "ts" | "mpg"
        | "mpeg" | "ogv" | "flv" | "wmv" => MediaKind::Video,

        "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" | "aif" | "aiff" => {
            MediaKind::Audio
        }

        "glb" | "gltf" => MediaKind::Model3d,

        _ => MediaKind::Other,
    }
}

pub fn classify_path(path: &Path) -> MediaKind {
    classify_ext(&ext_lower(path))
}

pub fn is_media_path(path: &Path) -> bool {
    classify_path(path) != MediaKind::Other
}

/// Whether WebView2 can display this image directly in an <img> tag without FFmpeg transcoding.
pub fn is_webview_native_image(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" | "bmp" | "ico"
    )
}

/// Whether Rust's `image` crate can decode this directly for fast thumbnails without spawning FFmpeg.
pub fn is_rust_image_decodable(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "tga"
    )
}

/// Whether WebView2 <video> typically plays this container natively (H.264/VP8/VP9/AV1).
/// ProRes MOV or MKV may still need fallback poster/preview, handled gracefully in UI.
pub fn is_webview_native_video(ext: &str) -> bool {
    matches!(ext, "mp4" | "m4v" | "webm" | "mov" | "ogv")
}

/// Whether WebView2 <audio> plays this container natively.
pub fn is_webview_native_audio(ext: &str) -> bool {
    matches!(ext, "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus")
}

pub fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        "psd" => "image/vnd.adobe.photoshop",
        "exr" => "image/x-exr",
        "dpx" => "image/x-dpx",
        "tga" => "image/x-tga",
        "heic" | "heif" => "image/heic",
        "jxl" => "image/jxl",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "ogv" => "video/ogg",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

/// Whether a format can belong to a numbered image sequence (VFX plates, renders).
pub fn is_sequence_candidate_ext(ext: &str) -> bool {
    matches!(
        ext,
        "exr" | "dpx" | "png" | "tif" | "tiff" | "jpg" | "jpeg" | "tga" | "webp"
    )
}
