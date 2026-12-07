//! Background GitHub Releases auto-update checker.

use std::time::Duration;

use serde::Deserialize;

const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/mahirburaktekin/ytmusic-rs/releases/latest";

/// Information about a newer release available on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
    html_url: String,
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` when `latest` is a strictly higher semantic version than
/// `current` (ignoring any leading `'v'`/`'V'`).
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Checks the GitHub Releases API on a detached `ytm-update` thread and passes
/// `Some(UpdateInfo)` if a newer release is available, or `None` otherwise.
pub fn check_latest_async(on_result: impl FnOnce(Option<UpdateInfo>) + Send + 'static) {
    let spawn = std::thread::Builder::new()
        .name("ytm-update".into())
        .spawn(move || {
            let info = fetch_latest();
            on_result(info);
        });
    if let Err(err) = spawn {
        log::debug!("failed to spawn ytm-update thread: {err}");
    }
}

fn fetch_latest() -> Option<UpdateInfo> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(4)))
        .timeout_global(Some(Duration::from_secs(4)))
        .user_agent("ytmusic-rs")
        .build()
        .into();

    let mut resp = agent
        .get(LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| log::debug!("update check request failed: {e}"))
        .ok()?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| log::debug!("update check body read failed: {e}"))
        .ok()?;
    let release: LatestRelease = serde_json::from_str(&body)
        .map_err(|e| log::debug!("update check JSON parse failed: {e}"))
        .ok()?;

    if is_newer(env!("CARGO_PKG_VERSION"), &release.tag_name) {
        Some(UpdateInfo {
            version: release.tag_name,
            url: release.html_url,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_newer_compares_semver_with_optional_v_prefix() {
        assert!(is_newer("0.1.0", "v0.2.0"));
        assert!(is_newer("v0.1.0", "0.1.1"));
        assert!(is_newer("0.9.9", "v1.0.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.2.0", "v0.2.0"));
        assert!(!is_newer("1.0.0", "v0.99.99"));
        assert!(!is_newer("0.1.0", "not-a-version"));
        assert!(!is_newer("invalid", "v0.2.0"));
    }
}
