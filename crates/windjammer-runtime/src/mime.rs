//! MIME type detection
//!
//! Windjammer's `std::mime` module maps to these functions.
//! Known extensions must return the same strings as `std/mime.wj` constants
//! (including `; charset=utf-8` where those constants include it).

use std::path::Path;

pub use crate::mime_core::{
    APPLICATION_JAVASCRIPT, APPLICATION_JSON, APPLICATION_OCTET_STREAM, APPLICATION_PDF,
    APPLICATION_SOURCEMAP, APPLICATION_TYPESCRIPT, APPLICATION_WASM, APPLICATION_XML,
    APPLICATION_ZIP, AUDIO_MPEG, AUDIO_OGG, AUDIO_WAV, AUDIO_WEBM, FONT_OTF, FONT_TTF, FONT_WOFF,
    FONT_WOFF2, IMAGE_GIF, IMAGE_ICO, IMAGE_JPEG, IMAGE_PNG, IMAGE_SVG, IMAGE_WEBP, TEXT_CSS,
    TEXT_CSV, TEXT_HTML, TEXT_PLAIN, TEXT_XML, VIDEO_MP4, VIDEO_OGG, VIDEO_WEBM,
};

/// MIME type from a file path: the shared table, else `application/octet-stream`
pub fn from_path<P: AsRef<Path>>(path: P) -> String {
    std::string::String::from(crate::mime_core::from_path(std::convert::AsRef::as_ref(
        &path,
    )))
}

/// MIME type from a file extension: the shared table, else `application/octet-stream`
pub fn from_extension(ext: &str) -> String {
    std::string::String::from(crate::mime_core::from_extension(ext))
}

/// Check if MIME type is text-based (mirrors `std/mime.wj`)
pub fn is_text(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || mime_type.starts_with("application/json")
        || mime_type.starts_with("application/javascript")
        || mime_type.starts_with("application/xml")
}

/// Check if MIME type is image
pub fn is_image(mime_type: &str) -> bool {
    mime_type.starts_with("image/")
}

/// Check if MIME type is video
pub fn is_video(mime_type: &str) -> bool {
    mime_type.starts_with("video/")
}

/// Check if MIME type is audio
pub fn is_audio(mime_type: &str) -> bool {
    mime_type.starts_with("audio/")
}

/// Check if MIME type is application
pub fn is_application(mime_type: &str) -> bool {
    mime_type.starts_with("application/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_from_path() {
        assert_eq!(from_path("test.html"), TEXT_HTML);
        assert_eq!(from_path("test.js"), APPLICATION_JAVASCRIPT);
        assert_eq!(from_path("test.json"), APPLICATION_JSON);
        assert_eq!(from_path("test.png"), IMAGE_PNG);
        assert_eq!(from_path("test.wasm"), APPLICATION_WASM);
    }

    #[test]
    fn test_from_extension() {
        assert_eq!(from_extension("html"), TEXT_HTML);
        assert_eq!(from_extension("css"), TEXT_CSS);
        assert_eq!(from_extension("json"), APPLICATION_JSON);
        assert_eq!(from_extension("jpg"), IMAGE_JPEG);
    }

    #[test]
    fn unknown_extension_is_octet_stream() {
        assert_eq!(from_extension("xyz"), APPLICATION_OCTET_STREAM);
        assert_eq!(from_extension(".XYZ"), APPLICATION_OCTET_STREAM);
        assert_eq!(from_path("a/b.xyz"), APPLICATION_OCTET_STREAM);
        assert_eq!(from_path("noext"), APPLICATION_OCTET_STREAM);
    }

    #[test]
    fn test_type_checks() {
        assert!(is_text(TEXT_HTML));
        assert!(is_text(APPLICATION_JSON));
        assert!(is_image(IMAGE_PNG));
        assert!(is_application(APPLICATION_JSON));
        assert!(!is_text(IMAGE_PNG));
    }
}
