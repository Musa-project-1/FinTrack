use crate::api_proxy::DEFAULT_ORIGIN;
use url::Url;

pub fn validate_external_url(raw: &str, public_origin: &str) -> Result<Url, &'static str> {
    const INVALID: &str = "External URL not allowed";
    let authority = raw
        .strip_prefix("https://")
        .ok_or(INVALID)?
        .split(['/', '?', '#'])
        .next()
        .ok_or(INVALID)?;
    if authority.is_empty()
        || authority.contains('@')
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    let origin = url.origin().ascii_serialization();
    if url.host_str() == Some("github.com") {
        const RELEASES: &str = "/Musa-project-1/FinTrack/releases";
        // URL parsing normalizes dot segments, including percent-encoded ones.
        let raw_path = raw["https://".len() + authority.len()..]
            .split(['?', '#'])
            .next()
            .unwrap();
        if authority != "github.com"
            || raw_path != url.path()
            || !url
                .path()
                .strip_prefix(RELEASES)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            return Err(INVALID);
        }
    } else if !["https://wa.me", DEFAULT_ORIGIN, public_origin].contains(&origin.as_str()) {
        return Err(INVALID);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_finkas_github_releases() {
        let check = |s| validate_external_url(s, DEFAULT_ORIGIN);
        for url in [
            "https://github.com/Musa-project-1/FinTrack/releases",
            "https://github.com/Musa-project-1/FinTrack/releases/tag/v1.2.0-native",
        ] {
            assert!(check(url).is_ok(), "{url}");
        }
        for url in [
            "https://github.com/other/repo",
            "https://github.com/Musa-project-1/FinTrack/issues",
            "https://github.com/Musa-project-1/FinTrack/releases-evil",
            "https://github.com/Musa-project-1/FinTrack/releases/../settings",
            "https://github.com/Musa-project-1/FinTrack/releases/tag/%2e%2e/latest",
            "https://user@github.com/Musa-project-1/FinTrack/releases/",
            "https://github.com.evil/Musa-project-1/FinTrack/releases/",
        ] {
            assert!(check(url).is_err(), "{url}");
        }
    }

    #[test]
    fn checks_exact_https_origins_and_rejects_ambiguous_urls() {
        let check = |s| validate_external_url(s, "https://example.org:8443");
        for url in [
            "https://wa.me/62?text=a%0Ab",
            "https://finkas.vercel.app/privacy",
            "https://example.org:8443/",
        ] {
            assert!(check(url).is_ok());
        }
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "http://wa.me/",
            "https://evil.org",
            "https://wa.me.evil.org",
            "https://wa.me@evil.org",
            "https://x@wa.me",
            "https://wa.me:444",
            "https://example.org",
            "https://wa.me\\@evil.org",
            "https://wa.me/\0",
            "https://wa.\nme",
            "https:///wa.me/",
        ] {
            assert!(check(url).is_err(), "{url}");
        }
    }
}
