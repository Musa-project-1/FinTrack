use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, ImageFormat};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Cursor;

use crate::api_proxy::ApiResponse;
use crate::models::BuktiMeta;
use crate::session::{ApiResult, FinkasClient};

pub const MAX_ATTACHMENT_SIZE_BYTES: usize = 512 * 1024;

pub const ALLOWED_MIME_TYPES: [&str; 4] = [
    "image/jpeg",
    "image/png",
    "image/webp",
    "application/pdf",
];

const ALLOWED_EXTENSIONS: [&str; 5] = [".jpg", ".jpeg", ".png", ".webp", ".pdf"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedAttachment {
    pub name: String,
    pub mime_type: String,
    pub size: usize,
    pub bytes: Vec<u8>,
}

/// Format byte size into a human-readable string matching `handlers/attachments.ts`.
pub fn format_file_size(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_owned();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{kb:.0} KB")
        };
    }
    format!("{:.1} MB", kb / 1024.0)
}

fn normalize_mime(raw: &str) -> String {
    let m = raw.trim().to_ascii_lowercase();
    if m == "image/jpg" {
        "image/jpeg".to_owned()
    } else {
        m
    }
}

/// Enforce allowlist for downloadable attachment MIME types.
pub fn resolve_safe_download_mime(mime_type: &str) -> &'static str {
    let norm = normalize_mime(mime_type);
    ALLOWED_MIME_TYPES
        .iter()
        .copied()
        .find(|&allowed| allowed == norm)
        .unwrap_or("application/octet-stream")
}

/// Sanitize download filename (strips path separators, control chars, leading dots).
pub fn sanitize_attachment_filename(filename: &str, fallback: &str) -> String {
    let tail = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let cleaned: String = tail
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '<' | '>' | ':' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stripped = cleaned.trim_start_matches('.').trim();
    let truncated: String = stripped.chars().take(120).collect();
    if truncated.is_empty() || truncated == "." || truncated == ".." {
        fallback.to_owned()
    } else {
        truncated
    }
}

/// Validate attachment size, MIME type, and extension matching `handlers/attachments.ts`.
pub fn validate_attachment(filename: &str, mime: &str, size: usize) -> Result<(), String> {
    if size == 0 {
        return Err("Berkas bukti kosong atau tidak dapat dibaca.".to_owned());
    }
    if size > MAX_ATTACHMENT_SIZE_BYTES {
        return Err(format!(
            "Ukuran berkas ({}) melebihi batas maksimal 512 KiB.",
            format_file_size(size as u64)
        ));
    }

    let norm_mime = normalize_mime(mime);
    let lower_name = filename.trim().to_ascii_lowercase();
    let mime_matches = ALLOWED_MIME_TYPES.contains(&norm_mime.as_str());
    let ext_matches = ALLOWED_EXTENSIONS.iter().any(|ext| lower_name.ends_with(ext));

    if !norm_mime.is_empty() && !mime_matches {
        return Err(
            "Format berkas tidak didukung. Pilih berkas JPEG, PNG, WebP, atau PDF.".to_owned(),
        );
    }
    if norm_mime.is_empty() && !ext_matches {
        return Err(
            "Format berkas tidak didukung. Pilih berkas JPEG, PNG, WebP, atau PDF.".to_owned(),
        );
    }
    if !lower_name.is_empty() && !ext_matches {
        return Err(
            "Ekstensi berkas tidak didukung. Pilih berkas JPEG, PNG, WebP, atau PDF.".to_owned(),
        );
    }
    Ok(())
}

fn replace_ext_with_jpg(filename: &str) -> String {
    match filename.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => format!("{stem}.jpg"),
        _ => format!("{filename}.jpg"),
    }
}

/// Compress oversized raster images (JPEG/PNG/WebP) down to `<= max_bytes` using
/// progressively smaller max dimensions and JPEG quality steps.
/// Skips PDFs and payloads already within `max_bytes`.
pub fn compress_attachment_bytes(
    filename: &str,
    mime: &str,
    bytes: &[u8],
    max_bytes: usize,
) -> (String, String, Vec<u8>) {
    let norm_mime = normalize_mime(mime);
    let is_pdf = norm_mime == "application/pdf"
        || filename.trim().to_ascii_lowercase().ends_with(".pdf");
    if is_pdf || bytes.len() <= max_bytes {
        return (filename.to_owned(), mime.to_owned(), bytes.to_vec());
    }

    let Ok(format) = image::guess_format(bytes) else {
        return (filename.to_owned(), mime.to_owned(), bytes.to_vec());
    };
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
        return (filename.to_owned(), mime.to_owned(), bytes.to_vec());
    }

    let Ok(img) = image::load_from_memory(bytes) else {
        return (filename.to_owned(), mime.to_owned(), bytes.to_vec());
    };

    const MAX_DIMS: [u32; 6] = [1600, 1200, 960, 720, 560, 420];
    const QUALITIES: [u8; 5] = [86, 74, 62, 50, 38];

    let mut smallest: Option<Vec<u8>> = None;
    let jpg_name = replace_ext_with_jpg(filename);

    for max_dim in MAX_DIMS {
        let resized = if img.width() > max_dim || img.height() > max_dim {
            img.resize(max_dim, max_dim, FilterType::Triangle)
        } else {
            img.clone()
        };
        let rgb = resized.to_rgb8();
        for quality in QUALITIES {
            let mut out = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(Cursor::new(&mut out), quality);
            if encoder
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .is_err()
            {
                continue;
            }
            if out.len() <= max_bytes {
                return (jpg_name, "image/jpeg".to_owned(), out);
            }
            if smallest
                .as_ref()
                .is_none_or(|prev| out.len() < prev.len())
            {
                smallest = Some(out);
            }
        }
    }

    if let Some(best) = smallest {
        if best.len() < bytes.len() {
            return (jpg_name, "image/jpeg".to_owned(), best);
        }
    }
    (filename.to_owned(), mime.to_owned(), bytes.to_vec())
}

/// Upload an attachment via `/api/data` (`action: "uploadAttachment"`), auto-compressing
/// oversized raster images before validation and base64 encoding.
pub async fn upload_attachment(
    client: &FinkasClient,
    group_id: &str,
    id_transaksi: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> ApiResult<Option<BuktiMeta>> {
    let (final_name, final_mime, final_bytes) =
        compress_attachment_bytes(filename, mime, bytes, MAX_ATTACHMENT_SIZE_BYTES);
    let effective_mime = if final_mime.trim().is_empty() {
        "image/jpeg".to_owned()
    } else {
        normalize_mime(&final_mime)
    };
    if let Err(err) = validate_attachment(&final_name, &effective_mime, final_bytes.len()) {
        return ApiResult {
            status: false,
            http_status: 400,
            message: err,
            unauthorized: false,
            updated_at: None,
            data: None,
        };
    }

    let b64 = BASE64.encode(&final_bytes);
    let payload = json!({
        "idTransaksi": id_transaksi.trim(),
        "file": {
            "name": final_name,
            "type": effective_mime,
            "size": final_bytes.len(),
            "base64": b64,
        }
    });

    match client
        .data_request_raw("uploadAttachment", group_id, payload, true, true)
        .await
    {
        ApiResponse::TransportError => ApiResult::transport_error(),
        ApiResponse::Http(body) => {
            let ok = body["status"].as_bool().unwrap_or(false);
            let meta = if ok {
                serde_json::from_value(body["data"]["bukti"].clone()).ok()
            } else {
                None
            };
            ApiResult {
                status: ok,
                http_status: body["httpStatus"].as_u64().unwrap_or(0) as u16,
                message: body["message"]
                    .as_str()
                    .unwrap_or(if ok {
                        "Bukti transaksi berhasil diunggah."
                    } else {
                        "Gagal mengunggah bukti."
                    })
                    .to_owned(),
                unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                updated_at: body["updatedAt"].as_str().map(str::to_owned),
                data: ok.then_some(meta),
            }
        }
    }
}

/// Download an attachment via `/api/data` (`action: "readAttachment"`).
pub async fn download_attachment(
    client: &FinkasClient,
    group_id: &str,
    id_transaksi: &str,
) -> ApiResult<DownloadedAttachment> {
    match client
        .data_request_raw(
            "readAttachment",
            group_id,
            json!({ "idTransaksi": id_transaksi.trim() }),
            false,
            true,
        )
        .await
    {
        ApiResponse::TransportError => ApiResult::transport_error(),
        ApiResponse::Http(body) => {
            let ok = body["status"].as_bool().unwrap_or(false);
            let http_status = body["httpStatus"].as_u64().unwrap_or(0) as u16;
            if !ok {
                return ApiResult {
                    status: false,
                    http_status,
                    message: body["message"]
                        .as_str()
                        .unwrap_or("Bukti transaksi tidak ditemukan.")
                        .to_owned(),
                    unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                    updated_at: None,
                    data: None,
                };
            }
            let data = &body["data"];
            let clean_b64: String = data["base64"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let Ok(bytes) = BASE64.decode(clean_b64.as_bytes()) else {
                return ApiResult {
                    status: false,
                    http_status: 500,
                    message: "Data bukti transaksi rusak.".to_owned(),
                    unauthorized: false,
                    updated_at: None,
                    data: None,
                };
            };
            let name = sanitize_attachment_filename(
                data["name"].as_str().unwrap_or_default(),
                "bukti-transaksi",
            );
            let mime_type =
                resolve_safe_download_mime(data["type"].as_str().unwrap_or_default()).to_owned();
            let size = data["size"]
                .as_u64()
                .map(|n| n as usize)
                .unwrap_or(bytes.len());
            ApiResult {
                status: true,
                http_status,
                message: "OK".to_owned(),
                unauthorized: false,
                updated_at: None,
                data: Some(DownloadedAttachment {
                    name,
                    mime_type,
                    size,
                    bytes,
                }),
            }
        }
    }
}

/// Delete an attachment via `/api/data` (`action: "deleteAttachment"`).
pub async fn delete_attachment(
    client: &FinkasClient,
    group_id: &str,
    id_transaksi: &str,
) -> ApiResult<()> {
    match client
        .data_request_raw(
            "deleteAttachment",
            group_id,
            json!({ "idTransaksi": id_transaksi.trim() }),
            true,
            true,
        )
        .await
    {
        ApiResponse::TransportError => ApiResult::transport_error(),
        ApiResponse::Http(body) => {
            let ok = body["status"].as_bool().unwrap_or(false);
            ApiResult {
                status: ok,
                http_status: body["httpStatus"].as_u64().unwrap_or(0) as u16,
                message: body["message"]
                    .as_str()
                    .unwrap_or(if ok {
                        "Bukti transaksi berhasil dihapus."
                    } else {
                        "Gagal menghapus bukti."
                    })
                    .to_owned(),
                unauthorized: body["unauthorized"].as_bool().unwrap_or(false),
                updated_at: body["updatedAt"].as_str().map(str::to_owned),
                data: ok.then_some(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn filename_sanitization_and_validation() {
        assert_eq!(
            sanitize_attachment_filename("../../evil:file?.png", "fallback"),
            "evil_file_.png"
        );
        assert_eq!(sanitize_attachment_filename("...", "fallback"), "fallback");
        assert!(validate_attachment("nota.jpg", "image/jpeg", 1024).is_ok());
        assert!(validate_attachment("evil.html", "text/html", 100).is_err());
        assert!(validate_attachment("big.pdf", "application/pdf", MAX_ATTACHMENT_SIZE_BYTES + 1).is_err());
        assert_eq!(resolve_safe_download_mime("text/html"), "application/octet-stream");
        assert_eq!(resolve_safe_download_mime("image/jpg"), "image/jpeg");
    }

    #[test]
    fn compress_skips_pdf_and_shrinks_oversized_noise_png() {
        let fake_pdf = vec![b'%'; MAX_ATTACHMENT_SIZE_BYTES + 100];
        let (n, m, b) =
            compress_attachment_bytes("doc.pdf", "application/pdf", &fake_pdf, MAX_ATTACHMENT_SIZE_BYTES);
        assert_eq!(n, "doc.pdf");
        assert_eq!(m, "application/pdf");
        assert_eq!(b.len(), fake_pdf.len());

        // Construct a large high-entropy PNG exceeding 64 KiB target.
        let mut img = RgbImage::new(800, 600);
        let mut seed: u32 = 0x1234_5678;
        for pixel in img.pixels_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let r = (seed >> 24) as u8;
            let g = (seed >> 16) as u8;
            let b_ch = (seed >> 8) as u8;
            *pixel = Rgb([r, g, b_ch]);
        }
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
        let target = 64 * 1024;
        assert!(png_bytes.len() > target);

        let (out_name, out_mime, out_bytes) =
            compress_attachment_bytes("struk.png", "image/png", &png_bytes, target);
        assert_eq!(out_name, "struk.jpg");
        assert_eq!(out_mime, "image/jpeg");
        assert!(out_bytes.len() <= target, "got {} bytes", out_bytes.len());
    }
}
