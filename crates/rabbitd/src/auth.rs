//! The local auth token and the checks on who a request is from.

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use sha2::{Digest, Sha256};

pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0; bytes];
    getrandom::fill(&mut buffer).expect("the OS random source is unavailable");
    buffer.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read the token file, creating it (mode 0600) on first use.
pub fn load_or_create_token(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Ok(token) if token.trim().len() >= 32 => {
            fs::set_permissions(path, Permissions::from_mode(0o600))?;
            return Ok(token.trim().to_owned());
        }
        Ok(_) => fs::remove_file(path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let token = random_hex(32);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(token.as_bytes())?;
    Ok(token)
}

/// Native clients send no `Origin`; browsers always do, and only a page served
/// from this very address, or from `tailnet` (the `host[:port]` remote access
/// serves, while on), may connect.
pub fn origin_allowed(origin: Option<&[u8]>, port: u16, tailnet: Option<&str>) -> bool {
    origin.is_none_or(|origin| {
        ["127.0.0.1", "localhost"]
            .iter()
            .any(|host| origin == format!("http://{host}:{port}").as_bytes())
            || tailnet.is_some_and(|host| origin == format!("https://{host}").as_bytes())
    })
}

/// The `Host` a request named: this machine, or `tailnet`. A browser led here
/// by another name (DNS rebinding) sends that name.
pub fn host_allowed(host: Option<&[u8]>, tailnet: Option<&str>) -> bool {
    host.is_some_and(|host| {
        is_loopback_host(host)
            || tailnet.is_some_and(|name| {
                host.eq_ignore_ascii_case(name.as_bytes())
                    || host.eq_ignore_ascii_case(format!("{name}:443").as_bytes())
            })
    })
}

/// A loopback name. Any port: a local forwarder (`ssh -L`) names its own.
pub fn is_loopback_host(host: &[u8]) -> bool {
    let name = match host.iter().position(|&b| b == b':') {
        Some(colon) if host[colon + 1..].iter().all(u8::is_ascii_digit) => &host[..colon],
        Some(_) => return false,
        None => host,
    };
    name == b"127.0.0.1" || name.eq_ignore_ascii_case(b"localhost")
}

/// The token of `Authorization: Bearer <token>`.
pub fn bearer(header: Option<&[u8]>) -> Option<&str> {
    let token = std::str::from_utf8(header?.strip_prefix(b"Bearer ")?).ok()?;
    (!token.is_empty()).then_some(token)
}

/// Compared without an early exit; only the length shows.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && std::hint::black_box(a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b))) == 0
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_private_and_stable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let token = load_or_create_token(&path).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(load_or_create_token(&path).unwrap(), token);
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn checks() {
        let tailnet = Some("mac.ts.net");
        assert!(origin_allowed(None, 80, None));
        assert!(origin_allowed(Some(b"http://127.0.0.1:80"), 80, None));
        assert!(origin_allowed(Some(b"https://mac.ts.net"), 80, tailnet));
        assert!(!origin_allowed(Some(b"https://mac.ts.net"), 80, None));
        for origin in [
            "null",
            "http://evil.example",
            "http://localhost:81",
            "http://mac.ts.net",
            "https://mac.ts.net.evil.example",
            "https://mac.ts.net:8443",
        ] {
            assert!(
                !origin_allowed(Some(origin.as_bytes()), 80, tailnet),
                "{origin}"
            );
        }
        assert!(host_allowed(Some(b"localhost:8080"), None));
        assert!(host_allowed(Some(b"mac.ts.net"), tailnet));
        assert!(!host_allowed(Some(b"mac.ts.net"), None));
        assert!(!host_allowed(Some(b"evil.example:80"), tailnet));
        assert!(!host_allowed(None, tailnet));
        assert!(!host_allowed(Some(b"127.0.0.1.evil.example"), tailnet));
        assert!(!host_allowed(Some(b"localhost:80.evil.example"), tailnet));
        assert_eq!(bearer(Some(b"Bearer abc")), Some("abc"));
        for header in [None, Some(&b"abc"[..]), Some(b"Bearer ")] {
            assert_eq!(bearer(header), None);
        }
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd") && !same(b"abc", b"ab"));
    }
}
