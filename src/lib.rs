/// Convert a location-bar entry into a safe navigation URL or a search query.
pub fn normalize_address(input: &str) -> Option<String> {
    let entry = input.trim();
    if entry.is_empty() {
        return None;
    }
    if entry.eq_ignore_ascii_case("about:blank") {
        return Some("about:blank".into());
    }
    let lower = entry.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(entry.into());
    }
    // Never pass a pasted script, file path, or other privileged scheme to WebView2.
    if entry.split('/').next().is_some_and(|head| head.contains(':'))
        && !lower.starts_with("localhost:")
        && !entry.split('/').next().is_some_and(|head| head.contains('.'))
    {
        return None;
    }
    let host = entry.split('/').next().unwrap_or_default().split(':').next().unwrap_or_default();
    if !entry.chars().any(char::is_whitespace) && (host.contains('.') || host == "localhost") {
        let scheme = if host == "localhost" { "http://" } else { "https://" };
        return Some(format!("{scheme}{entry}"));
    }
    let mut query = String::new();
    for byte in entry.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            query.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(query, "%{byte:02X}").ok()?;
        }
    }
    Some(format!("https://www.bing.com/search?q={query}"))
}

#[cfg(test)]
mod tests {
    use super::normalize_address;

    #[test]
    fn address_defaults_to_https_and_trims_whitespace() {
        assert_eq!(normalize_address(" example.org/path "), Some("https://example.org/path".into()));
        assert_eq!(normalize_address("HTTPS://example.org"), Some("HTTPS://example.org".into()));
    }

    #[test]
    fn local_addresses_use_http_and_blank_page_is_allowed() {
        assert_eq!(normalize_address("localhost:3000"), Some("http://localhost:3000".into()));
        assert_eq!(normalize_address("about:blank"), Some("about:blank".into()));
    }

    #[test]
    fn rejects_empty_or_unsafe_schemes() {
        assert_eq!(normalize_address("   "), None);
        assert_eq!(normalize_address("javascript:alert(1)"), None);
        assert_eq!(normalize_address("file:///C:/test"), None);
    }

    #[test]
    fn searches_when_input_is_not_a_host() {
        assert_eq!(normalize_address("rust webview"), Some("https://www.bing.com/search?q=rust%20webview".into()));
        assert_eq!(normalize_address("你好 世界"), Some("https://www.bing.com/search?q=%E4%BD%A0%E5%A5%BD%20%E4%B8%96%E7%95%8C".into()));
    }
}
