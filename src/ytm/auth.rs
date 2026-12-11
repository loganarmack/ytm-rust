use std::time::{SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};

pub const YTM_ORIGIN: &str = "https://music.youtube.com";

#[derive(Debug, Clone)]
pub struct AuthCredentials {
    pub cookie_header: String,
    pub sapisid: String,
}

impl AuthCredentials {
    /// Parse a pasted Cookie header, raw `cookie: ...` line, or cURL/header dump.
    pub fn from_raw_input(input: &str) -> Option<Self> {
        let cookie_header = normalize_cookie_input(input)?;
        let sapisid = extract_sapisid(&cookie_header)?;
        Some(Self {
            cookie_header,
            sapisid,
        })
    }

    /// Generate `SAPISIDHASH <unix_ts>_<sha1_hex>` authorization header value.
    pub fn sapisid_hash_header(&self) -> String {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        compute_sapisidhash(&self.sapisid, YTM_ORIGIN, ts)
    }
}

pub fn compute_sapisidhash(sapisid: &str, origin: &str, timestamp_secs: u64) -> String {
    let payload = format!("{timestamp_secs} {sapisid} {origin}");
    let mut hasher = Sha1::new();
    hasher.update(payload.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("SAPISIDHASH {timestamp_secs}_{digest}")
}

/// Accepts either a plain `k=v; k2=v2` string, a `cookie: ...` header line,
/// or multi-line HTTP request headers / cURL `-H 'cookie: ...'` output.
pub fn normalize_cookie_input(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Check if user pasted full request headers or a curl command.
    for line in trimmed.lines() {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("cookie:") {
            let offset = l.len() - rest.len();
            let val = l[offset..].trim().trim_end_matches(&['\'', '"'][..]);
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
        // Handle curl `-H 'cookie: ...'` or `-b '...'`
        if let Some(idx) = lower.find("cookie:") {
            let after = &l[idx + "cookie:".len()..];
            let val = after
                .trim()
                .trim_end_matches(&['\'', '"', '\\', ' '][..])
                .trim();
            if val.contains('=') {
                return Some(val.to_string());
            }
        }
    }

    // Otherwise assume the entire input is the cookie string itself.
    let cleaned = trimmed
        .strip_prefix("Cookie:")
        .or_else(|| trimmed.strip_prefix("cookie:"))
        .unwrap_or(trimmed)
        .trim();
    if cleaned.contains('=') {
        Some(cleaned.to_string())
    } else {
        None
    }
}

pub fn extract_sapisid(cookie_header: &str) -> Option<String> {
    let mut fallback_3p = None;
    let mut fallback_1p = None;

    for pair in cookie_header.split(';') {
        let pair = pair.trim();
        let Some((name, val)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        match name {
            "SAPISID" => return Some(val.to_string()),
            "__Secure-3PAPISID" => fallback_3p = Some(val.to_string()),
            "__Secure-1PAPISID" => fallback_1p = Some(val.to_string()),
            _ => {}
        }
    }

    fallback_3p.or(fallback_1p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_cookie_and_sapisid() {
        let raw = "HSID=abc; SAPISID=my_secret_sap/123; SID=xyz";
        let creds = AuthCredentials::from_raw_input(raw).expect("valid cookie");
        assert_eq!(creds.sapisid, "my_secret_sap/123");
    }

    #[test]
    fn parses_multiline_headers_with_3papisid() {
        let raw = "accept: */*\ncookie: VISITOR_INFO1_LIVE=foo; __Secure-3PAPISID=fallback_sap\nuser-agent: Mozilla";
        let creds = AuthCredentials::from_raw_input(raw).expect("valid headers");
        assert_eq!(creds.sapisid, "fallback_sap");
    }

    #[test]
    fn computes_expected_sapisidhash_format() {
        let h = compute_sapisidhash("test_sid", YTM_ORIGIN, 1700000000);
        assert!(h.starts_with("SAPISIDHASH 1700000000_"));
        assert_eq!(h.len(), "SAPISIDHASH 1700000000_".len() + 40);
    }
}
