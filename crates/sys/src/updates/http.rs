//! HTTPS through the Windows TLS stack and certificate store.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use omni_core::Cancel;
use ureq::ResponseExt;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

fn agent(https_only: bool, timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        // Proxy variables of the environment are under the control of the unelevated user.
        .proxy(None)
        .user_agent(concat!("OmniTune/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(timeout))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

#[derive(Debug)]
pub enum Error {
    NotFound,
    Cancelled,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound => f.write_str("HTTP 404"),
            Error::Cancelled => f.write_str("cancelled"),
            Error::Other(e) => f.write_str(e),
        }
    }
}

fn convert(e: ureq::Error) -> Error {
    match e {
        ureq::Error::StatusCode(404) => Error::NotFound,
        other => Error::Other(other.to_string()),
    }
}

fn other(e: impl std::fmt::Display) -> Error {
    Error::Other(e.to_string())
}

/// `https_only` may only be false for the plain connectivity probe.
pub fn get_text(url: &str, https_only: bool, timeout: Duration) -> Result<String, Error> {
    let mut response = agent(https_only, timeout).get(url).call().map_err(convert)?;
    response.body_mut().with_config().limit(16 << 20).read_to_string().map_err(convert)
}

/// Streams `url` into the new file `target`. `host_ok` checks the host after all redirects.
pub fn download(
    url: &str,
    target: &Path,
    limit: u64,
    cancel: &Cancel,
    host_ok: impl Fn(&str) -> bool,
) -> Result<(), Error> {
    let response =
        agent(true, Duration::from_secs(3600)).get(url).call().map_err(convert)?;
    let host = response.get_uri().host().unwrap_or("").to_ascii_lowercase();
    if !host_ok(&host) {
        return Err(Error::Other(format!("untrusted download host {host}")));
    }
    let mut reader = response.into_body().into_reader();
    let mut file = File::create(target).map_err(other)?;
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(other)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Err(Error::Other("download is larger than expected".into()));
        }
        file.write_all(&buf[..n]).map_err(other)?;
    }
    file.sync_all().map_err(other)
}
