//! Kiểm tra bản mới thủ công (TASKS_RUST R9.08, D36): so sánh số phiên bản và chọn bản mới nhất trong
//! danh sách release. Không tự cập nhật; app chỉ báo và mở link tải khi người dùng bấm. Logic thuần.

use std::cmp::Ordering;

/// "v1.4.0-beta.1" thành (1, 4, 0, có hậu tố tiền phát hành). None khi không đọc được.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64, bool)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match s.split_once(['-', '+']) {
        Some((c, _)) if s.contains('-') && s.find('-') < s.find('+').or(Some(usize::MAX)) => {
            (c, true)
        }
        Some((c, _)) => (c, false),
        None => (s, false),
    };
    let mut parts = core.split('.');
    let n = |p: Option<&str>| -> Option<u64> { p.map_or(Some(0), |x| x.parse().ok()) };
    let major = parts.next()?.parse().ok()?;
    let minor = n(parts.next())?;
    let patch = n(parts.next())?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// So sánh hai phiên bản: bản tiền phát hành nhỏ hơn bản chính thức cùng số. None nếu không đọc được.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (x, y) = (parse_version(a)?, parse_version(b)?);
    Some((x.0, x.1, x.2, !x.3).cmp(&(y.0, y.1, y.2, !y.3)))
}

/// `latest` có mới hơn `current` không (không đọc được thì coi là không).
pub fn is_newer(current: &str, latest: &str) -> bool {
    compare(latest, current) == Some(Ordering::Greater)
}

/// Bản mới nhất trong danh sách tên phiên bản, bỏ bản tiền phát hành khi `stable_only`.
pub fn latest<'a>(versions: &[&'a str], stable_only: bool) -> Option<&'a str> {
    versions
        .iter()
        .copied()
        .filter(|v| parse_version(v).is_some_and(|p| !(stable_only && p.3)))
        .max_by(|a, b| compare(a, b).unwrap_or(Ordering::Equal))
}

/// Trang danh sách release (API công khai, không cần token; D36: không có token GitHub trong app).
pub const RELEASES_API: &str = "https://api.github.com/repos/Kiel-learn-to-dev/ChefPDF/releases";

/// Kết quả một lần kiểm tra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Newer {
        version: String,
        url: String,
    },
    /// Repo chưa có bản phát hành chính thức nào.
    NoReleases,
}

/// Đọc JSON danh sách release của GitHub và so với `current`. Bỏ bản nháp và bản tiền phát hành.
pub fn interpret(current: &str, json: &str) -> Result<UpdateStatus, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("phản hồi không đọc được: {e}"))?;
    let list = value.as_array().ok_or_else(|| {
        value.get("message").and_then(|m| m.as_str()).map_or_else(
            || "phản hồi không phải danh sách".to_string(),
            str::to_string,
        )
    })?;
    let stable: Vec<(&str, &str)> = list
        .iter()
        .filter(|r| {
            !r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false)
                && !r
                    .get("prerelease")
                    .and_then(|d| d.as_bool())
                    .unwrap_or(false)
        })
        .filter_map(|r| Some((r.get("tag_name")?.as_str()?, r.get("html_url")?.as_str()?)))
        .collect();
    let tags: Vec<&str> = stable.iter().map(|(tag, _)| *tag).collect();
    let Some(best) = latest(&tags, true) else {
        return Ok(UpdateStatus::NoReleases);
    };
    if is_newer(current, best) {
        let url = stable
            .iter()
            .find(|(tag, _)| *tag == best)
            .map(|(_, url)| (*url).to_string())
            .unwrap_or_default();
        Ok(UpdateStatus::Newer {
            version: best.trim_start_matches(['v', 'V']).to_string(),
            url,
        })
    } else {
        Ok(UpdateStatus::UpToDate)
    }
}

/// Địa chỉ danh sách release. Chỉ E2E (`CHEF_E2E=1`) được thay bằng `CHEF_E2E_RELEASES_URL` (ví dụ `file://`).
pub fn releases_url() -> String {
    let e2e = std::env::var("CHEF_E2E").as_deref() == Ok("1");
    releases_url_for(e2e, std::env::var("CHEF_E2E_RELEASES_URL").ok().as_deref())
}

pub fn releases_url_for(e2e: bool, override_url: Option<&str>) -> String {
    match override_url {
        Some(url) if e2e && !url.is_empty() => url.to_string(),
        _ => RELEASES_API.to_string(),
    }
}

/// Tham số của `curl.exe`: không token, không cookie, chỉ một header `Accept` (D36).
pub fn curl_args(url: &str) -> Vec<String> {
    [
        "--silent",
        "--show-error",
        "--location",
        "--max-time",
        "10",
        "--header",
        "Accept: application/vnd.github+json",
        "--user-agent",
        "update-check",
        url,
    ]
    .iter()
    .map(|a| a.to_string())
    .collect()
}

/// Tải danh sách release bằng `curl.exe` (có sẵn trên Windows 10+), chờ tối đa 10 giây. Lỗi mạng trả
/// thông điệp ngắn. Chạy trong luồng nền, không gọi từ luồng giao diện.
pub fn fetch(url: &str) -> Result<String, String> {
    let mut command = std::process::Command::new("curl.exe");
    command.args(curl_args(url));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command
        .output()
        .map_err(|e| format!("không chạy được curl: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let first = err.lines().next().unwrap_or("lỗi mạng").trim();
        return Err(first.to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_url_is_overridden_only_in_e2e_mode() {
        assert_eq!(
            releases_url_for(false, Some("file:///x.json")),
            RELEASES_API
        );
        assert_eq!(releases_url_for(true, None), RELEASES_API);
        assert_eq!(releases_url_for(true, Some("")), RELEASES_API);
        assert_eq!(
            releases_url_for(true, Some("file:///x.json")),
            "file:///x.json"
        );
    }

    #[test]
    fn curl_arguments_carry_no_credentials_and_end_with_the_url() {
        let args = curl_args("https://example.test/releases");
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.test/releases")
        );
        for arg in &args {
            let lower = arg.to_lowercase();
            for secret in ["authorization", "bearer", "token", "password", "cookie"] {
                assert!(!lower.contains(secret), "{secret} in {arg}");
            }
        }
        let headers: Vec<&String> = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(flag, _)| flag.as_str() == "--header")
            .map(|(_, value)| value)
            .collect();
        assert_eq!(headers.len(), 1, "chỉ một header Accept: {headers:?}");
        assert!(headers[0].starts_with("Accept:"));
    }

    #[test]
    fn parses_common_shapes() {
        assert_eq!(parse_version("1.4.0"), Some((1, 4, 0, false)));
        assert_eq!(parse_version("v1.4"), Some((1, 4, 0, false)));
        assert_eq!(parse_version(" 2 "), Some((2, 0, 0, false)));
        assert_eq!(parse_version("1.4.0-beta.1"), Some((1, 4, 0, true)));
        assert_eq!(parse_version("1.4.0+build5"), Some((1, 4, 0, false)));
        for bad in ["", "a.b", "1.x", "1.2.3.4", "v"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn ordering_and_latest() {
        assert!(is_newer("1.3.0", "1.4.0") && is_newer("1.9.9", "1.10.0"));
        assert!(!is_newer("1.4.0", "1.4.0") && !is_newer("1.4.0", "1.3.9"));
        assert!(
            is_newer("1.4.0-beta.1", "1.4.0"),
            "bản chính thức mới hơn bản thử"
        );
        assert!(!is_newer("1.4.0", "1.4.0-beta.1"));
        assert!(!is_newer("x", "1.0.0") && !is_newer("1.0.0", "y"));
        let all = ["v1.3.0", "v1.4.0-beta.1", "v1.2.9", "junk", "v1.4.0-beta.2"];
        assert_eq!(latest(&all, true), Some("v1.3.0"));
        assert_eq!(latest(&all, false), Some("v1.4.0-beta.2"));
        assert_eq!(latest(&["junk"], true), None);
    }
    #[test]
    fn interprets_release_lists() {
        let json = r#"[
            {"tag_name":"v1.5.0-beta.1","html_url":"https://x/b","prerelease":true,"draft":false},
            {"tag_name":"v1.4.1","html_url":"https://x/141","prerelease":false,"draft":false},
            {"tag_name":"v9.9.9","html_url":"https://x/draft","prerelease":false,"draft":true},
            {"tag_name":"v1.3.0","html_url":"https://x/130","prerelease":false,"draft":false}
        ]"#;
        assert_eq!(
            interpret("1.4.0", json),
            Ok(UpdateStatus::Newer {
                version: "1.4.1".into(),
                url: "https://x/141".into()
            })
        );
        assert_eq!(interpret("1.4.1", json), Ok(UpdateStatus::UpToDate));
        assert_eq!(interpret("2.0.0", json), Ok(UpdateStatus::UpToDate));
        assert_eq!(interpret("1.4.0", "[]"), Ok(UpdateStatus::NoReleases));
        assert_eq!(
            interpret("1.4.0", r#"{"message":"API rate limit exceeded"}"#),
            Err("API rate limit exceeded".into())
        );
        assert!(interpret("1.4.0", "không phải json").is_err());
    }
}
