//! Constants and text rules of the launcher (SPEC-A sections 1, 2.4, 2.7, 8.2-8.4).
//!
//! Everything here is a pure function over strings: the normalisers for the saved settings, the
//! server-address check, the rule that keeps the CDN's raw host name off the screen, and the small
//! formatting helpers the install flow shows to the player.

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

/// Default game server (SPEC-A 1, `LauncherConfig.DefaultHost`).
pub const DEFAULT_HOST: &str = "bezgelor.com";
/// The CDN folder that holds `manifest.json` and the mirror files; trailing `/` (SPEC-A 1).
pub const CDN_BASE_URL: &str = "https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/";
/// Name shown to players instead of the CDN address (SPEC-A 1).
pub const CDN_LABEL: &str = "WS Launcher";
/// The CDN's raw host name; it must never reach the screen (SPEC-A 1, [`hide_cdn_host`]).
pub const CDN_HOST: &str = "d17s00zad4zt3s.cloudfront.net";
/// True while the CDN is serving (SPEC-A 1, `CdnAvailable`).
pub const CDN_AVAILABLE: bool = true;
/// `User-Agent` of the installer and of the CDN probe (SPEC-A 1).
pub const USER_AGENT: &str = "WSLauncher/1.0";

/// What [`hide_cdn_host`] puts in place of [`CDN_HOST`].
const CDN_HOST_REPLACEMENT: &str = "WS Launcher CDN";

/// `NormalizeLanguage` (SPEC-A 2.4): trim, strip surrounding double quotes, lower-case; only `de`
/// and `fr` survive, everything else (including an empty value) becomes `en`.
pub fn normalize_language(lang: &str) -> &'static str {
    match lang.trim().trim_matches('"').to_lowercase().as_str() {
        "de" => "de",
        "fr" => "fr",
        _ => "en",
    }
}

/// `NormalizeSourceMode` (SPEC-A 2.4): `custom` and `mirror` stay (case-sensitive, no trimming),
/// anything else, including `CDN`, `Mirror` and an empty value, becomes `cdn`.
pub fn normalize_source_mode(mode: &str) -> &'static str {
    match mode {
        "custom" => "custom",
        "mirror" => "mirror",
        _ => "cdn",
    }
}

/// `NormalizeLook` (SPEC-A 2.2): exactly `bezgelor` stays, everything else becomes `nexus`.
pub fn normalize_look(look: &str) -> &'static str {
    if look == "bezgelor" {
        "bezgelor"
    } else {
        "nexus"
    }
}

/// Keys tried, in this order, when a server-list entry (a JSON object) is pasted (SPEC-A 2.4 step 2).
const HOST_KEYS: [&str; 7] = [
    "Hostname", "HostName", "hostname", "Host", "host", "Address", "address",
];

/// `NormalizeHost` (SPEC-A 2.4): turns what was typed or pasted into a server address the client can
/// use (`host` or `host:port`), or the exact problem text to show.
///
/// Accepts a whole URL (only host and a non-default port are kept) and a server-list JSON entry
/// such as `{"Name":"x","Hostname":"bezgelor.com"}`. Case is kept except for the URL step, which
/// lower-cases the host like .NET's `Uri.Host`.
pub fn normalize_host(input: &str) -> Result<String, String> {
    let mut text: String = input.trim().trim_matches('"').trim().to_string();

    if text.starts_with('{') {
        match serde_json::from_str::<Value>(&text) {
            Err(_) => {
                return Err("That is not a server address or a server-list entry.".to_string())
            }
            Ok(doc) => {
                for key in HOST_KEYS {
                    if let Some(Value::String(s)) = doc.get(key) {
                        text = s.trim().to_string();
                        break;
                    }
                }
            }
        }
    }

    // A URL pasted whole: keep only the host part (and the port when it is not the scheme's default).
    if text.contains("://") {
        if let Some(host_port) = url_host_port(&text) {
            text = host_port;
        }
    }

    if text.is_empty() {
        return Err("Enter a server address.".to_string());
    }
    if text.encode_utf16().count() > 253 {
        return Err("That address is too long.".to_string());
    }
    if !text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return Err(format!(
            "\"{text}\" is not a server address (only letters, digits, '.', '-' and ':' are allowed)."
        ));
    }
    Ok(text)
}

/// The .NET `Uri` step of [`normalize_host`]: `uri.IsDefaultPort ? uri.Host : uri.Host + ":" + uri.Port`.
/// `None` when .NET's `Uri.TryCreate` would fail or the host is empty (the text is then left as typed).
fn url_host_port(text: &str) -> Option<String> {
    let u = Url::parse(text).ok()?;
    let host = u.host_str()?;
    if host.is_empty() {
        return None;
    }
    // An internationalised host name would come back punycoded here but unicode from .NET; leave
    // such text as typed so it is refused by the character check, never silently rewritten.
    let authority = text.split_once("://").map_or("", |(_, rest)| rest);
    let authority = authority.split(['/', '?', '#', '\\']).next().unwrap_or("");
    if !authority.is_ascii() {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let port = u
        .port()
        .filter(|p| dotnet_default_port(u.scheme()) != Some(*p));
    Some(match port {
        Some(p) => format!("{host}:{p}"),
        None => host,
    })
}

/// Default ports .NET's `Uri` knows for a scheme (`UriParser` table).
fn dotnet_default_port(scheme: &str) -> Option<u16> {
    Some(match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        "gopher" => 70,
        "nntp" | "news" => 119,
        "mailto" => 25,
        "telnet" => 23,
        "ldap" => 389,
        "ssh" | "sftp" => 22,
        "net.tcp" => 808,
        _ => return None,
    })
}

/// `HideCdnHost` (SPEC-A 1): ordinal, case-insensitive replace of [`CDN_HOST`] by
/// `WS Launcher CDN`; `None` stays `None`.
pub fn hide_cdn_host(text: Option<&str>) -> Option<String> {
    text.map(hide_cdn_host_str)
}

/// [`hide_cdn_host`] for a plain `&str`.
pub fn hide_cdn_host_str(text: &str) -> String {
    let needle = CDN_HOST.as_bytes();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0; // start of the part of `text` not yet copied
    let mut i = 0;
    // CDN_HOST is ASCII, and ASCII bytes never occur inside a multi-byte UTF-8 sequence, so a
    // byte-wise scan always lands on character boundaries.
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            out.push_str(&text[copied..i]);
            out.push_str(CDN_HOST_REPLACEMENT);
            i += needle.len();
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `IsHttpUrl` (SPEC-A 2.7): after trimming, an absolute `http://` or `https://` address with a host.
pub fn is_http_url(url: &str) -> bool {
    let t = url.trim();
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    match Url::parse(t) {
        Ok(u) => {
            matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
        }
        Err(_) => false,
    }
}

/// `SourceName` (SPEC-A 8.3): `the WS Launcher CDN` for the CDN, else the URL's host (lower
/// case, no port), else the URL text itself when it does not parse.
pub fn source_name(url: &str) -> String {
    if url == CDN_BASE_URL {
        return "the WS Launcher CDN".to_string();
    }
    match Url::parse(url) {
        Ok(u) => u.host_str().unwrap_or("").to_ascii_lowercase(),
        Err(_) => url.to_string(),
    }
}

/// `Gb` (SPEC-A 8.2): decimal gigabytes (`bytes / 1e9`) with one decimal, rounded half away from
/// zero, for example `format_gb(36_992_785_140)` is `"37.0"`.
pub fn format_gb(bytes: u64) -> String {
    // Integer arithmetic: tenths of a GB = round(bytes / 1e8), exact at every tie.
    let tenths = (u128::from(bytes) + 50_000_000) / 100_000_000;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// `MirrorCacheDir`'s id (SPEC-A 8.4): the first 12 lower-case hex digits of the SHA-256 of the
/// URL's UTF-8 bytes, after trimming and removing every trailing `/`.
/// The CDN's `https://d17s00zad4zt3s.cloudfront.net/wildstar-16042/` gives `a9679fd6167e`.
pub fn mirror_cache_id(url: &str) -> String {
    let digest = Sha256::digest(url.trim().trim_end_matches('/').as_bytes());
    let mut hex = String::with_capacity(12);
    for b in &digest[..6] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_examples() {
        assert_eq!(normalize_language("EN"), "en");
        assert_eq!(normalize_language(" \"De\" "), "de");
        assert_eq!(normalize_language("fr"), "fr");
        assert_eq!(normalize_language("es"), "en");
        assert_eq!(normalize_language(""), "en");
        assert_eq!(normalize_language("FR "), "fr");
    }

    #[test]
    fn source_mode_and_look() {
        assert_eq!(normalize_source_mode("mirror"), "mirror");
        assert_eq!(normalize_source_mode("custom"), "custom");
        assert_eq!(normalize_source_mode("Custom"), "cdn");
        assert_eq!(normalize_source_mode(" custom"), "cdn");
        assert_eq!(normalize_source_mode(""), "cdn");
        assert_eq!(normalize_look("bezgelor"), "bezgelor");
        assert_eq!(normalize_look("Bezgelor"), "nexus");
        assert_eq!(normalize_look(""), "nexus");
    }

    #[test]
    fn host_examples_from_spec() {
        assert_eq!(normalize_host("bezgelor.com").unwrap(), "bezgelor.com");
        assert_eq!(
            normalize_host("  \"Example.COM\"  ").unwrap(),
            "Example.COM"
        );
        assert_eq!(
            normalize_host("https://Bezgelor.com/path").unwrap(),
            "bezgelor.com"
        );
        assert_eq!(
            normalize_host("https://h.example:8443/x").unwrap(),
            "h.example:8443"
        );
        assert_eq!(
            normalize_host("https://h.example:443/x").unwrap(),
            "h.example"
        );
        assert_eq!(
            normalize_host(r#"{"Name":"Bezgelor","Hostname":"bezgelor.com"}"#).unwrap(),
            "bezgelor.com"
        );
    }

    #[test]
    fn host_errors_from_spec() {
        assert_eq!(
            normalize_host(r#"{"Name":"x"}"#).unwrap_err(),
            "\"{\"Name\":\"x\"}\" is not a server address (only letters, digits, '.', '-' and ':' are allowed)."
        );
        assert_eq!(
            normalize_host("{oops").unwrap_err(),
            "That is not a server address or a server-list entry."
        );
        assert_eq!(normalize_host("").unwrap_err(), "Enter a server address.");
        assert_eq!(
            normalize_host("   ").unwrap_err(),
            "Enter a server address."
        );
        assert_eq!(
            normalize_host("a b").unwrap_err(),
            "\"a b\" is not a server address (only letters, digits, '.', '-' and ':' are allowed)."
        );
        assert_eq!(
            normalize_host(&"a".repeat(254)).unwrap_err(),
            "That address is too long."
        );
        assert!(normalize_host(&"a".repeat(253)).is_ok());
    }

    #[test]
    fn host_loose_character_rules() {
        // No structure check: these pass in the C# too.
        assert_eq!(normalize_host("a:b:c").unwrap(), "a:b:c");
        assert_eq!(normalize_host(":").unwrap(), ":");
        assert_eq!(normalize_host("[::1]").unwrap(), "[::1]");
        assert!(normalize_host("under_score.com").is_err());
        assert!(normalize_host("a/b").is_err());
        assert!(normalize_host("münchen.de").is_err());
    }

    #[test]
    fn host_url_details() {
        assert_eq!(normalize_host("http://H.Example:80/").unwrap(), "h.example");
        assert_eq!(
            normalize_host("http://h.example:8080").unwrap(),
            "h.example:8080"
        );
        assert_eq!(
            normalize_host("https://user:pw@h.example/p?q=1#f").unwrap(),
            "h.example"
        );
        assert_eq!(
            normalize_host("https://[::1]:8443/x").unwrap(),
            "[::1]:8443"
        );
        assert_eq!(normalize_host("https://[::1]:443/x").unwrap(), "[::1]");
        assert_eq!(
            normalize_host("ssh://Host.Example:22").unwrap(),
            "host.example"
        );
        assert_eq!(
            normalize_host("foo://Host.Example:99").unwrap(),
            "host.example:99"
        );
        assert_eq!(
            normalize_host("foo://Host.Example").unwrap(),
            "host.example"
        );
        // A URL pasted inside the JSON entry is reduced too.
        assert_eq!(
            normalize_host(r#"{"Address": " https://h.example:9000/ "}"#).unwrap(),
            "h.example:9000"
        );
        // Unusable URL: the text is left as typed and refused by the character check.
        assert!(normalize_host("http://").is_err());
        let no_host = ["fi", "le:///x"].concat(); // a URL with an empty host
        assert!(normalize_host(&no_host).is_err());
    }

    #[test]
    fn host_json_key_order_and_types() {
        // `Hostname` wins over `Host`; a non-string value is skipped.
        assert_eq!(
            normalize_host(r#"{"Host":"b.example","Hostname":"a.example"}"#).unwrap(),
            "a.example"
        );
        assert_eq!(
            normalize_host(r#"{"Hostname":5,"host":"c.example"}"#).unwrap(),
            "c.example"
        );
        assert_eq!(
            normalize_host(r#"{"Hostname":"  "}"#).unwrap_err(),
            "Enter a server address."
        );
    }

    #[test]
    fn hide_cdn_host_replaces_case_insensitively() {
        assert_eq!(hide_cdn_host(None), None);
        assert_eq!(
            hide_cdn_host(Some("Failed: D17S00ZAD4ZT3S.CloudFront.net timed out")).unwrap(),
            "Failed: WS Launcher CDN timed out"
        );
        assert_eq!(
            hide_cdn_host_str(
                "d17s00zad4zt3s.cloudfront.net and d17s00zad4zt3s.cloudfront.net/x é"
            ),
            "WS Launcher CDN and WS Launcher CDN/x é"
        );
        assert_eq!(hide_cdn_host_str("nothing here"), "nothing here");
        assert_eq!(hide_cdn_host_str(""), "");
        assert_eq!(
            hide_cdn_host_str("d17s00zad4zt3s.cloudfront.ne"),
            "d17s00zad4zt3s.cloudfront.ne"
        );
    }

    #[test]
    fn http_url_check() {
        assert!(is_http_url("https://example.com/mirror/"));
        assert!(is_http_url("  HTTP://example.com  "));
        assert!(!is_http_url("ftp://example.com"));
        assert!(!is_http_url("example.com"));
        assert!(!is_http_url(""));
        assert!(!is_http_url("http://"));
        assert!(!is_http_url("magnet:?xt=urn:btih:abc"));
        assert!(!is_http_url("https://exa mple.com"));
    }

    #[test]
    fn source_name_cases() {
        assert_eq!(source_name(CDN_BASE_URL), "the WS Launcher CDN");
        assert_eq!(
            source_name("https://Mirror.Example:8443/x/"),
            "mirror.example"
        );
        assert_eq!(source_name("not a url"), "not a url");
    }

    #[test]
    fn gb_formatting() {
        assert_eq!(format_gb(0), "0.0");
        assert_eq!(format_gb(36_992_785_140), "37.0");
        assert_eq!(format_gb(17_665_432_308), "17.7");
        assert_eq!(format_gb(49_999_999), "0.0");
        assert_eq!(format_gb(50_000_000), "0.1"); // tie rounds away from zero
        assert_eq!(format_gb(1_050_000_000), "1.1");
        assert_eq!(format_gb(1_049_999_999), "1.0");
        assert_eq!(format_gb(u64::MAX), "18446744073.7");
    }

    #[test]
    fn cache_id_vectors() {
        assert_eq!(
            mirror_cache_id("https://d17s00zad4zt3s.cloudfront.net/wildstar-16042"),
            "a9679fd6167e"
        );
        // The id ignores trailing slashes and surrounding blanks ...
        assert_eq!(mirror_cache_id(CDN_BASE_URL), "a9679fd6167e");
        assert_eq!(
            mirror_cache_id("  https://d17s00zad4zt3s.cloudfront.net/wildstar-16042//  "),
            "a9679fd6167e"
        );
        // ... for a non-CDN address too: the trailing slash, extra slashes and blanks change nothing.
        let plain = mirror_cache_id("https://other.example/m");
        assert_eq!(mirror_cache_id("https://other.example/m/"), plain);
        assert_eq!(mirror_cache_id("  https://other.example/m//  "), plain);
        // ... but hashing the slash would give the wrong id of SPEC-A 8.4: the id is the first six
        // bytes of the SHA-256 of the address without its slash, and a different address differs.
        let digest = Sha256::digest(b"https://other.example/m");
        let expected: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(plain, expected);
        let digest_with_slash = Sha256::digest(b"https://other.example/m/");
        let wrong: String = digest_with_slash[..6]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_ne!(plain, wrong);
        assert_ne!(plain, mirror_cache_id("https://other.example/n"));
        assert_eq!(mirror_cache_id("x").len(), 12);
    }

    #[test]
    fn constants_are_consistent() {
        assert!(CDN_BASE_URL.contains(CDN_HOST));
        assert!(CDN_BASE_URL.ends_with('/'));
        assert_eq!(USER_AGENT, "WSLauncher/1.0");
        assert_eq!(DEFAULT_HOST, "bezgelor.com");
        assert_eq!(CDN_LABEL, "WS Launcher");
    }
}
