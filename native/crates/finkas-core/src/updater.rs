use crate::{api_proxy::DEFAULT_ORIGIN, external_url::validate_external_url};
use reqwest::{header::ACCEPT, redirect::Policy, Client};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/Musa-project-1/FinTrack/releases/latest";
pub const GITHUB_RELEASES_WEB: &str = "https://github.com/Musa-project-1/FinTrack/releases/latest";

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
    let mut parts = raw.split(['-', '+']).next()?.split('.');
    let version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(version)
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    matches!((parse_semver(latest), parse_semver(current)), (Some(a), Some(b)) if a > b)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_url: String,
    pub notes: Option<String>,
    pub can_install_in_app: bool,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: Option<String>,
    body: Option<String>,
}

pub async fn check_github_release(
    current_version: &str,
    api_url: Option<&str>,
) -> Result<UpdateCheckResult, String> {
    let response = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(10))
        .user_agent(format!("Finkas/{current_version}"))
        .build()
        .map_err(|e| e.to_string())?
        .get(api_url.unwrap_or(GITHUB_RELEASES_API))
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub Releases HTTP {}", response.status()));
    }
    let release = response
        .json::<Release>()
        .await
        .map_err(|e| e.to_string())?;
    let release_url = release.html_url.filter(|raw| {
        raw.starts_with("https://github.com/Musa-project-1/FinTrack/releases/")
            && validate_external_url(raw, DEFAULT_ORIGIN).is_ok()
    });
    Ok(UpdateCheckResult {
        available: is_newer(&release.tag_name, current_version),
        current_version: current_version.into(),
        latest_version: Some(release.tag_name),
        release_url: release_url.unwrap_or_else(|| GITHUB_RELEASES_WEB.into()),
        notes: release.body.map(|s| s.chars().take(1200).collect()),
        can_install_in_app: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn parses_native_versions_and_compares_numerically() {
        for raw in ["1.1.0", "v1.1.0", "V1.1.0+build", "v1.1.0-native"] {
            assert_eq!(parse_semver(raw), Some((1, 1, 0)));
            assert!(!is_newer(raw, "1.1.0"));
        }
        assert!(is_newer("v1.2.0-native", "1.1.0"));
        assert!(is_newer("1.10.0", "v1.9.9"));
        assert!(!is_newer("v1.0.9-native", "1.1.0"));
        for bad in ["", "vv1.2.3", "2.0", "2.0.0.0", "next", "2.x.3"] {
            assert_eq!(parse_semver(bad), None);
            assert!(!is_newer(bad, "1.1.0"));
            assert!(!is_newer("2.0.0", bad));
        }
    }

    #[tokio::test]
    async fn checks_headers_release_links_and_unicode_notes() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", server.local_addr().unwrap());
        let valid = "https://github.com/Musa-project-1/FinTrack/releases/tag/v1.2.0-native";
        let worker = thread::spawn(move || {
            for url in [
                valid,
                "https://example.org/",
                "https://github.com/Musa-project-1/FinTrack/releases/../settings",
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut headers).unwrap() > 0);
                }
                let headers = headers.to_lowercase();
                assert!(headers.contains("user-agent: finkas/1.1.0"));
                assert!(headers.contains("accept: application/vnd.github+json"));
                let body = serde_json::json!({
                    "tag_name":"v1.2.0-native","html_url":url,"body":"界".repeat(1201)
                })
                .to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        for url in [valid, GITHUB_RELEASES_WEB, GITHUB_RELEASES_WEB] {
            let result = check_github_release("1.1.0", Some(&api)).await.unwrap();
            assert!(result.available && !result.can_install_in_app);
            assert_eq!(result.release_url, url);
            assert_eq!(result.latest_version.as_deref(), Some("v1.2.0-native"));
            assert_eq!(result.notes.unwrap(), "界".repeat(1200));
        }
        worker.join().unwrap();
    }
}
