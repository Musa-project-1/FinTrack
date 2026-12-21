//! Desktop-only 1-click Google Super Admin loopback bridge.
//!
//! Binds an ephemeral IPv4 loopback listener (`127.0.0.1:0`), opens the official
//! Finkas Web `/native-auth` page with `{port, state}` (256-bit CSPRNG hex),
//! receives the Google OAuth access token via a local HTTP `POST /callback`
//! body (never via URL query string), verifies `state` in constant time, and
//! closes the listener immediately.

#[cfg(not(target_os = "android"))]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[cfg(not(target_os = "android"))]
use std::time::{Duration, Instant};

#[cfg(not(target_os = "android"))]
use finkas_core::mutations::{constant_time_eq, generate_hex_nonce};
#[cfg(not(target_os = "android"))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(not(target_os = "android"))]
use tokio::net::{TcpListener, TcpStream};

#[cfg(not(target_os = "android"))]
const MAX_HTTP_BYTES: usize = 16 * 1024;
#[cfg(not(target_os = "android"))]
const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(not(target_os = "android"))]
const POLL_SLICE: Duration = Duration::from_millis(150);

#[cfg(not(target_os = "android"))]
pub struct GoogleLoopbackSession {
    pub auth_url: String,
    pub cancel: Arc<AtomicBool>,
    state: String,
    listener: TcpListener,
}

#[cfg(not(target_os = "android"))]
impl GoogleLoopbackSession {
    pub async fn bind(origin: &str, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Gagal membuka port lokal untuk login Google: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Gagal membaca port lokal: {e}"))?
            .port();
        let state = generate_hex_nonce(32)?;
        let base = origin.trim_end_matches('/');
        let auth_url = format!("{base}/native-auth?port={port}&state={state}");
        Ok(Self {
            auth_url,
            cancel,
            state,
            listener,
        })
    }

    pub async fn wait_for_token(self) -> Result<String, String> {
        let deadline = Instant::now() + LOGIN_TIMEOUT;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("Login Google dibatalkan.".to_owned());
            }
            if Instant::now() >= deadline {
                return Err("Waktu tunggu login Google habis (2 menit). Silakan coba lagi.".to_owned());
            }
            match tokio::time::timeout(POLL_SLICE, self.listener.accept()).await {
                Err(_) => continue,
                Ok(Err(e)) => {
                    return Err(format!("Koneksi lokal login Google terputus: {e}"));
                }
                Ok(Ok((stream, _peer))) => {
                    if let Some(token) = handle_connection(stream, &self.state).await {
                        return Ok(token);
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
async fn handle_connection(mut stream: TcpStream, expected_state: &str) -> Option<String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let read_deadline = Instant::now() + Duration::from_secs(2);
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        if Instant::now() >= read_deadline || buf.len() >= MAX_HTTP_BYTES {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_millis(500), stream.read(&mut chunk)).await
        {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(_)) | Err(_) => break,
        };
        let remaining = MAX_HTTP_BYTES.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(remaining)]);

        if header_end.is_none() {
            if let Some(pos) = find_header_end(&buf) {
                header_end = Some(pos);
                content_len = parse_content_length(&buf[..pos]).min(MAX_HTTP_BYTES);
            }
        }
        if let Some(end) = header_end {
            if buf.len() >= end + content_len {
                break;
            }
        }
    }

    let Some(end) = header_end else {
        let _ = write_html_response(&mut stream, "400 Bad Request", "Permintaan tidak valid.", false).await;
        return None;
    };

    let head = String::from_utf8_lossy(&buf[..end]);
    let request_line = head.lines().next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();
    let clean_path = path.split('?').next().unwrap_or(path);

    if method != "POST" || clean_path != "/callback" {
        let _ = write_html_response(
            &mut stream,
            "404 Not Found",
            "Endpoint autentikasi lokal tidak ditemukan.",
            false,
        )
        .await;
        return None;
    }

    if let Some(host) = parse_header_value(&head, "host") {
        let h = host.to_ascii_lowercase();
        if !h.starts_with("127.0.0.1:") && h != "127.0.0.1" {
            let _ = write_html_response(&mut stream, "400 Bad Request", "Host lokal tidak valid.", false).await;
            return None;
        }
    }
    if let Some(ct) = parse_header_value(&head, "content-type") {
        let ct_lower = ct.to_ascii_lowercase();
        if !ct_lower.starts_with("application/x-www-form-urlencoded") {
            let _ = write_html_response(&mut stream, "415 Unsupported Media Type", "Format permintaan tidak didukung.", false).await;
            return None;
        }
    }

    let body_end = (end + content_len).min(buf.len());
    let body_str = String::from_utf8_lossy(&buf[end..body_end]);
    let (token, state) = parse_form_token_and_state(&body_str);

    if !constant_time_eq(state.as_bytes(), expected_state.as_bytes()) {
        let _ = write_html_response(
            &mut stream,
            "400 Bad Request",
            "Token keamanan (state) tidak cocok. Tutup tab ini dan ulangi dari Finkas Native.",
            false,
        )
        .await;
        return None;
    }

    if !is_valid_google_token(&token) {
        let _ = write_html_response(
            &mut stream,
            "400 Bad Request",
            "Token Google tidak valid. Silakan ulangi login dari Finkas Native.",
            false,
        )
        .await;
        return None;
    }

    let _ = write_html_response(
        &mut stream,
        "200 OK",
        "Autentikasi Google diterima. Anda dapat menutup tab ini dan kembali ke aplikasi Finkas Native.",
        true,
    )
    .await;
    Some(token)
}

#[cfg(not(target_os = "android"))]
fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
}

#[cfg(not(target_os = "android"))]
fn parse_header_value<'a>(head: &'a str, target: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (name, val) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case(target) {
            Some(val.trim())
        } else {
            None
        }
    })
}

#[cfg(not(target_os = "android"))]
fn parse_content_length(header_bytes: &[u8]) -> usize {
    let head = String::from_utf8_lossy(header_bytes);
    head.lines()
        .find_map(|line| {
            let (name, val) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                val.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
}

#[cfg(not(target_os = "android"))]
fn is_valid_google_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 4096
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(not(target_os = "android"))]
fn percent_decode_form(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(val) = u8::from_str_radix(hex, 16) {
                        out.push(val);
                        i += 3;
                        continue;
                    }
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(not(target_os = "android"))]
pub(crate) fn parse_form_token_and_state(body: &str) -> (String, String) {
    let mut token = String::new();
    let mut state = String::new();
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let key = percent_decode_form(k);
            let val = percent_decode_form(v);
            match key.as_str() {
                "token" => token = val.trim().to_owned(),
                "state" => state = val.trim().to_ascii_lowercase(),
                _ => {}
            }
        }
    }
    (token, state)
}

#[cfg(not(target_os = "android"))]
async fn write_html_response(
    stream: &mut TcpStream,
    status: &str,
    message: &str,
    success: bool,
) -> std::io::Result<()> {
    let badge_bg = if success { "#059669" } else { "#dc2626" };
    let title = if success {
        "Login Super Admin Berhasil"
    } else {
        "Autentikasi Tidak Valid"
    };
    let icon = if success { "&#10003;" } else { "&#10005;" };
    let body = format!(
        "<!DOCTYPE html><html lang=\"id\"><head><meta charset=\"UTF-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title} — Finkas</title><style>body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#070d19;color:#f0f6fc;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;padding:24px}}main{{max-width:400px;width:100%;background:#0e172a;border:1px solid #1e2f50;border-radius:20px;padding:28px 24px;text-align:center;box-shadow:0 20px 44px rgba(0,0,0,.35)}}.badge{{width:56px;height:56px;border-radius:50%;background:{badge_bg};color:#fff;font-size:26px;font-weight:700;display:inline-flex;align-items:center;justify-content:center;margin-bottom:14px}}h1{{font-size:19px;margin:0 0 10px}}p{{font-size:13.5px;line-height:1.55;color:#94a3b8;margin:0}}</style></head><body><main><div class=\"badge\">{icon}</div><h1>{title}</h1><p>{message}</p></main></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn parses_form_urlencoded_token_and_state() {
        let (tok, st) = parse_form_token_and_state(
            "token=ya29.abc-123_XYZ%2E456&state=0123456789abcdef0123456789abcdef",
        );
        assert_eq!(tok, "ya29.abc-123_XYZ.456");
        assert_eq!(st, "0123456789abcdef0123456789abcdef");
        assert!(is_valid_google_token(&tok));
        assert!(!is_valid_google_token("bad token with spaces"));
    }

    #[tokio::test]
    async fn loopback_accepts_valid_post_and_ignores_invalid_state() {
        let cancel = Arc::new(AtomicBool::new(false));
        let session = GoogleLoopbackSession::bind("https://finkas.vercel.app", cancel)
            .await
            .unwrap();
        let port = session.listener.local_addr().unwrap().port();
        let state = session.state.clone();
        assert!(session
            .auth_url
            .starts_with(&format!("https://finkas.vercel.app/native-auth?port={port}&state=")));

        let waiter = tokio::spawn(async move { session.wait_for_token().await });

        // First send a bad state — listener must reject and keep waiting.
        let mut s1 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let bad_body = "token=ya29.bad&state=0000";
        let req1 = format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{bad_body}",
            bad_body.len()
        );
        s1.write_all(req1.as_bytes()).await.unwrap();
        let mut resp1 = String::new();
        let _ = s1.read_to_string(&mut resp1).await;
        assert!(resp1.starts_with("HTTP/1.1 400"));

        // Then send valid state + token.
        let mut s2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let ok_body = format!("token=ya29.valid_token_123&state={state}");
        let req2 = format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{ok_body}",
            ok_body.len()
        );
        s2.write_all(req2.as_bytes()).await.unwrap();
        let mut resp2 = String::new();
        let _ = s2.read_to_string(&mut resp2).await;
        assert!(resp2.starts_with("HTTP/1.1 200"));

        let received = waiter.await.unwrap().unwrap();
        assert_eq!(received, "ya29.valid_token_123");
    }
}
