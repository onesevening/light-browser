use std::{ffi::c_void, ptr, slice};

use url::{Host, Url};
use windows_sys::{
    Win32::Foundation::{ERROR_FILE_NOT_FOUND, GetLastError, GlobalFree},
    Win32::Networking::WinHttp::*,
    core::{PWSTR, w},
};

type ProxyResult = Result<Option<String>, &'static str>;

/// Resolve the current Windows user's proxy for an HTTP(S) download.
pub fn system_proxy(url: &str) -> Result<Option<String>, &'static str> {
    let url = Url::parse(url).map_err(|_| "Invalid download URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("System proxy lookup requires an HTTP(S) URL");
    }
    if is_loopback(&url) {
        return Ok(None);
    }

    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: config is writable; the returned strings belong to the caller.
    let ok = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } != 0;
    let status = if ok { 0 } else { unsafe { GetLastError() } };
    let pac = GlobalWide(config.lpszAutoConfigUrl);
    let proxy = GlobalWide(config.lpszProxy);
    let bypass = GlobalWide(config.lpszProxyBypass);
    if !ok {
        return if status == ERROR_FILE_NOT_FOUND {
            Ok(None)
        } else {
            Err("Could not read Windows proxy settings")
        };
    }

    let has_pac = !pac.read()?.trim().is_empty();
    if has_pac || config.fAutoDetect != 0 {
        if has_pac && has_userinfo(&pac.read()?) {
            return Err("Proxy auto-configuration credentials are not supported");
        }
        if let Some(result) =
            automatic_proxy(&url, has_pac.then_some(&pac), config.fAutoDetect != 0)?
        {
            return Ok(result);
        }
        // No WPAD configuration was found, so consult the manual settings.
    }

    if matches_bypass(&url, &bypass.read()?) {
        Ok(None)
    } else {
        manual_proxy(&proxy.read()?, url.scheme())
    }
}

struct GlobalWide(PWSTR);

impl GlobalWide {
    fn read(&self) -> Result<String, &'static str> {
        if self.0.is_null() {
            return Ok(String::new());
        }
        // SAFETY: WinHTTP returned a NUL-terminated UTF-16 string. This wrapper owns it.
        unsafe {
            let mut len = 0;
            while *self.0.add(len) != 0 {
                len += 1;
            }
            String::from_utf16(slice::from_raw_parts(self.0, len))
                .map_err(|_| "Invalid Windows proxy settings")
        }
    }
}

impl Drop for GlobalWide {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: The WinHTTP proxy APIs transfer ownership of their strings.
            unsafe { GlobalFree(self.0.cast()) };
        }
    }
}

struct Session(*mut c_void);

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: Session owns a valid WinHttpOpen handle.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

// Outer None indicates no WPAD configuration; inner None is an explicit DIRECT.
fn automatic_proxy(
    url: &Url,
    pac: Option<&GlobalWide>,
    detect: bool,
) -> Result<Option<Option<String>>, &'static str> {
    // SAFETY: The agent string is NUL-terminated; no proxy strings are needed.
    let handle = unsafe {
        WinHttpOpen(
            w!("Light Browser"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if handle.is_null() {
        return Err("Could not start Windows proxy lookup");
    }
    let session = Session(handle);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    if let Some(pac) = pac {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = pac.0;
    }
    // Keep destination credentials and fragments out of PAC evaluation.
    let mut target = url.clone();
    let _ = target.set_password(None);
    let _ = target.set_username("");
    target.set_fragment(None);
    let target: Vec<u16> = target.as_str().encode_utf16().chain([0]).collect();
    let mut result = WINHTTP_PROXY_INFO::default();
    // SAFETY: Session is live, URL pointers remain valid, and the output is writable.
    let ok =
        unsafe { WinHttpGetProxyForUrl(session.0, target.as_ptr(), &mut options, &mut result) }
            != 0;
    let status = if ok { 0 } else { unsafe { GetLastError() } };
    let proxy = GlobalWide(result.lpszProxy);
    let bypass = GlobalWide(result.lpszProxyBypass);
    if !ok {
        return if pac.is_none() && status == ERROR_WINHTTP_AUTODETECTION_FAILED {
            Ok(None)
        } else {
            Err("Windows could not resolve the automatic proxy")
        };
    }
    match result.dwAccessType {
        WINHTTP_ACCESS_TYPE_NO_PROXY => Ok(Some(None)),
        WINHTTP_ACCESS_TYPE_NAMED_PROXY if matches_bypass(url, &bypass.read()?) => Ok(Some(None)),
        WINHTTP_ACCESS_TYPE_NAMED_PROXY => pac_proxy(&proxy.read()?).map(Some),
        _ => Err("Unsupported Windows proxy result"),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            host == "localhost" || host.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

fn matches_bypass(url: &Url, bypass: &str) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    bypass
        .split(|c: char| c == ';' || c.is_ascii_whitespace())
        .any(|rule| {
            if rule.is_empty() {
                return false;
            }
            if rule.eq_ignore_ascii_case("<local>") {
                return matches!(url.host(), Some(Host::Domain(name)) if !name.contains('.'));
            }
            let (pattern, port) = match rule.rsplit_once(':') {
                Some((pattern, port)) if !pattern.contains(':') || pattern.ends_with(']') => {
                    let Ok(port) = port.parse::<u16>() else {
                        return false;
                    };
                    (pattern, Some(port))
                }
                _ => (rule, None),
            };
            if port.is_some() && port != url.port_or_known_default() {
                return false;
            }
            if let (Some(Host::Ipv6(address)), Ok(Host::Ipv6(pattern))) =
                (url.host(), Host::parse(pattern))
            {
                return address == pattern;
            }
            wildcard(pattern.as_bytes(), host.as_bytes())
        })
}

fn wildcard(mut pattern: &[u8], mut host: &[u8]) -> bool {
    // After a star, retry its suffix while consuming one more host byte each time.
    let mut retry = None;
    while let Some(&byte) = host.first() {
        match pattern.split_first() {
            Some((&b'*', rest)) => {
                pattern = rest;
                retry = Some((rest, host));
            }
            Some((first, rest)) if first.eq_ignore_ascii_case(&byte) => {
                pattern = rest;
                host = &host[1..];
            }
            _ => match retry {
                Some((rest, [_, more @ ..])) => {
                    pattern = rest;
                    host = more;
                    retry = Some((rest, more));
                }
                _ => return false,
            },
        }
    }
    pattern.iter().all(|&c| c == b'*')
}

fn manual_proxy(spec: &str, scheme: &str) -> ProxyResult {
    let mut matching = None;
    let mut general = None;
    let mut socks = false;
    for entry in spec
        .split(|c: char| c == ';' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
    {
        if let Some((protocol, address)) = entry.split_once('=') {
            if protocol.eq_ignore_ascii_case(scheme) {
                if matching.replace(address).is_some() {
                    return Err("Multiple Windows proxies for one protocol are not supported");
                }
            } else if protocol.eq_ignore_ascii_case("socks") {
                socks = true;
            }
        } else if general.replace(entry).is_some() {
            return Err("Multiple Windows proxies are not supported");
        }
    }
    match matching.or(general) {
        Some(proxy) => http_proxy(proxy).map(Some),
        None if socks => Err("SOCKS proxies are not supported by aria2"),
        None => Ok(None),
    }
}

fn pac_proxy(spec: &str) -> ProxyResult {
    let mut words = spec.split_ascii_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some(word), None, None) if word.eq_ignore_ascii_case("direct") => Ok(None),
        (Some(host), None, None) => http_proxy(host).map(Some),
        (Some(kind), Some(host), None) if kind.eq_ignore_ascii_case("proxy") => {
            http_proxy(host).map(Some)
        }
        _ => Err("Unsupported Windows automatic proxy or proxy chain"),
    }
}

fn has_userinfo(raw: &str) -> bool {
    let authority = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    authority
        .trim_start_matches(['/', '\\'])
        .split(['/', '\\', '?', '#'])
        .next()
        .is_some_and(|s| s.contains('@'))
}

fn http_proxy(raw: &str) -> Result<String, &'static str> {
    const INVALID: &str = "Invalid Windows HTTP proxy address";
    if raw.is_empty()
        || raw.contains([';', ',', '\\'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(INVALID);
    }
    if has_userinfo(raw) {
        return Err("Proxy credentials are not supported");
    }
    let address = if let Some((scheme, address)) = raw.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") {
            return Err("Only HTTP proxies are supported by aria2");
        }
        address
    } else {
        raw
    };
    if address.starts_with('/') {
        return Err(INVALID);
    }
    let mut proxy = Url::parse(&format!("http://{address}")).map_err(|_| INVALID)?;
    if proxy.host().is_none()
        || proxy.path() != "/"
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return Err(INVALID);
    }
    proxy.set_path("");
    Ok(proxy.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_unauthenticated_http_proxies() {
        for proxy in ["example.com:8080", "HTTP://example.com:8080/"] {
            assert_eq!(http_proxy(proxy), Ok("http://example.com:8080".into()));
        }
        assert_eq!(http_proxy("[::1]:8080"), Ok("http://[::1]:8080".into()));
        for proxy in [
            "socks5://example.com:1080",
            "https://example.com:8080",
            "user:secret@example.com:8080",
            "http://@example.com",
            "example.com:8080/path",
            "example.com:8080?query",
        ] {
            assert!(http_proxy(proxy).is_err());
        }
    }

    #[test]
    fn selects_manual_proxy_by_target_scheme() {
        let spec = "HTTP=plain.test:8080; HTTPS=secure.test:8081";
        assert_eq!(
            manual_proxy(spec, "http"),
            Ok(Some("http://plain.test:8080".into()))
        );
        assert_eq!(
            manual_proxy(spec, "https"),
            Ok(Some("http://secure.test:8081".into()))
        );
        assert_eq!(manual_proxy("http=plain.test:8080", "https"), Ok(None));
        assert!(manual_proxy("socks=other.test:1080", "https").is_err());
    }

    #[test]
    fn respects_case_insensitive_bypass_rules_and_ports() {
        let bypass = "<LOCAL>; *.Corp.TEST:443; [2001:db8::1]:8443";
        for address in [
            "https://intranet",
            "https://app.corp.test",
            "https://[2001:db8::1]:8443",
        ] {
            assert!(matches_bypass(&Url::parse(address).unwrap(), bypass));
        }
        for address in [
            "https://app.corp.test:8443",
            "https://corp.test",
            "https://intranet.",
            "https://192.0.2.1",
            "https://[2001:db8::1]",
        ] {
            assert!(!matches_bypass(&Url::parse(address).unwrap(), bypass));
        }
    }

    #[test]
    fn bypasses_loopback_by_default() {
        for address in [
            "https://localhost.",
            "http://a.localhost",
            "http://127.55.0.1",
            "https://[::1]",
        ] {
            assert!(is_loopback(&Url::parse(address).unwrap()));
        }
        assert!(!is_loopback(
            &Url::parse("https://notlocalhost.test").unwrap()
        ));
    }

    #[test]
    fn rejects_proxy_chains_instead_of_trying_direct() {
        assert!(pac_proxy("proxy.test:8080; DIRECT").is_err());
        assert!(pac_proxy("one.test:8080 two.test:8080").is_err());
        assert_eq!(
            pac_proxy("PROXY proxy.test:8080"),
            Ok(Some("http://proxy.test:8080".into()))
        );
        assert_eq!(pac_proxy("DIRECT"), Ok(None));
    }
}
