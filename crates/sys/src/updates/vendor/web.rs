//! Plain GET requests against an allow list of hosts. HTTPS only, redirects are followed by hand
//! so that every hop is checked, no proxy taken from environment variables.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use omni_core::Cancel;
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const MAX_TEXT: u64 = 16 * 1024 * 1024;
pub const MAX_DOWNLOAD: u64 = 3 * 1024 * 1024 * 1024;

/// ASUS lists download links with raw spaces in the query.
fn encode(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for b in url.trim().bytes() {
        if b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// https, default port, no user info, host asus.com or *.asus.com. Returns the Uri to request.
pub fn asus_uri(url: &str) -> Option<Uri> {
    if url.chars().any(char::is_control) {
        return None;
    }
    let uri: Uri = encode(url).parse().ok()?;
    let authority = uri.authority()?;
    let host = authority.host().to_ascii_lowercase();
    let ok = uri.scheme_str() == Some("https")
        && !authority.as_str().contains('@')
        && uri.port_u16().is_none_or(|p| p == 443)
        && (host == "asus.com" || host.ends_with(".asus.com"));
    ok.then_some(uri)
}

fn agent(global: Duration) -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(global))
        .timeout_connect(Some(Duration::from_secs(30)))
        .user_agent(omni_core::product::NAME)
        .build()
        .into()
}

/// API text; a redirect is an error (as before).
pub fn get_text(url: &str) -> Result<String, String> {
    let uri = asus_uri(url).ok_or_else(|| format!("URL rejected: {url}"))?;
    let mut res = agent(Duration::from_secs(25)).get(uri).call().map_err(|e| e.to_string())?;
    if res.status().as_u16() != 200 {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    res.body_mut().with_config().limit(MAX_TEXT).read_to_string().map_err(|e| e.to_string())
}

/// Resolves a `Location` header against the current address.
fn join(base: &Uri, location: &str) -> String {
    if location.contains("://") {
        return location.to_string();
    }
    let origin = format!(
        "{}://{}",
        base.scheme_str().unwrap_or("https"),
        base.authority().map_or("", |a| a.as_str())
    );
    if location.starts_with("//") {
        format!("{}:{location}", base.scheme_str().unwrap_or("https"))
    } else if location.starts_with('/') {
        format!("{origin}{location}")
    } else {
        let dir = base.path().rsplit_once('/').map_or("", |(d, _)| d);
        format!("{origin}{dir}/{location}")
    }
}

pub fn download(url: &str, target: &Path, cancel: &Cancel) -> Result<(), String> {
    let mut current = url.to_string();
    let agent = agent(Duration::from_secs(3600));
    for _ in 0..4 {
        let uri = asus_uri(&current).ok_or_else(|| format!("URL rejected: {current}"))?;
        let mut res = agent.get(uri.clone()).call().map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            let location = res.headers().get("location").and_then(|v| v.to_str().ok()).ok_or("redirect without Location")?;
            current = join(&uri, location);
            continue;
        }
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let mut reader = res.body_mut().with_config().limit(MAX_DOWNLOAD).reader();
        let mut file = File::create_new(target).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                return file.flush().map_err(|e| e.to_string());
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    Err("too many redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list() {
        for ok in [
            "https://dlcdnets.asus.com/pub/ASUS/mb/04LAN/x.zip?model=ROG STRIX X870E-E GAMING WIFI",
            "https://www.asus.com/support/api/product.asmx/GetPDDrivers",
            "https://rog.asus.com:443/x",
        ] {
            assert!(asus_uri(ok).is_some(), "{ok}");
        }
        for bad in [
            "http://dlcdnets.asus.com/x.zip",
            "https://dlcdnets.asus.com.evil.example/x.zip",
            "https://evilasus.com/x.zip",
            "https://dlcdnets.asus.com:8443/x.zip",
            "https://user@dlcdnets.asus.com/x.zip",
            "ftp://dlcdnets.asus.com/x.zip",
            "https://127.0.0.1:53000/asus",
            "https://evil.example\\@asus.com/x",
            "https://evil.example/?u=https://asus.com",
            "",
            "not a url",
        ] {
            assert!(asus_uri(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn redirects_resolve() {
        let base: Uri = "https://a.asus.com/p/q.zip?x=1".parse().unwrap();
        assert_eq!(join(&base, "/z"), "https://a.asus.com/z");
        assert_eq!(join(&base, "r.zip"), "https://a.asus.com/p/r.zip");
        assert_eq!(join(&base, "//evil.example/z"), "https://evil.example/z");
        assert!(asus_uri(&join(&base, "//evil.example/z")).is_none());
    }
}
