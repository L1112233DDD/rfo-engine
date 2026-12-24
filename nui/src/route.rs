//! Which bytes answer which URL. Pure, so it is testable without a browser.

use rfo_shared::valid_ui_resource;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const ROOT_URL: &str = "https://nui.rfo/";
const PAGE_HOST_PREFIX: &str = "cfx-nui-";
/// `shim.js` moves `https://<resource>/<name>` here: same origin, so no CORS preflight.
const CALLBACK_PATH: &str = "__cb/";

#[derive(Debug, PartialEq)]
pub enum Route {
    Root,
    File { resource: String, path: String },
    Callback { resource: String, name: String },
    /// A public web address: the browser loads it itself.
    Web,
    Refused,
}

pub fn page_url(resource: &str, entry: &str) -> String {
    format!("https://{PAGE_HOST_PREFIX}{resource}/{entry}")
}

pub fn route(method: &str, url: &str) -> Route {
    let Some(rest) = url.strip_prefix("https://") else {
        // Inline content never leaves the page.
        return if url.starts_with("data:") || url.starts_with("blob:") { Route::Web } else { Route::Refused };
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.split(['?', '#']).next().unwrap_or("");
    let host = authority.to_ascii_lowercase();
    if host == "nui.rfo" {
        return if path.is_empty() { Route::Root } else { Route::Refused };
    }
    if let Some(resource) = host.strip_prefix(PAGE_HOST_PREFIX) {
        if !valid_ui_resource(resource) {
            return Route::Refused;
        }
        let resource = resource.to_string();
        let path = percent_decode(path);
        return match path.strip_prefix(CALLBACK_PATH) {
            Some(name) if method == "POST" => Route::Callback { resource, name: name.to_string() },
            Some(_) => Route::Refused,
            None => Route::File { resource, path },
        };
    }
    if is_public_host(&host) { Route::Web } else { Route::Refused }
}

/// Keeps pages away from this computer and the home network.
fn is_public_host(authority: &str) -> bool {
    if authority.contains('@') {
        return false;
    }
    if let Some(v6) = authority.strip_prefix('[') {
        let Some(ip) = v6.split(']').next().and_then(|s| s.parse::<Ipv6Addr>().ok()) else { return false };
        // Only global unicast, 2000::/3.
        return ip.segments()[0] & 0xE000 == 0x2000;
    }
    let host = authority.split(':').next().unwrap_or("").trim_end_matches('.');
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return !(ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast()
            || ip.is_multicast());
    }
    host.contains('.') && !host.ends_with(".local") && !host.ends_with(".localhost") && !host.ends_with(".rfo")
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_callbacks_are_told_apart() {
        assert_eq!(route("GET", ROOT_URL), Route::Root);
        assert_eq!(
            route("GET", &page_url("smsm_admin", "html/index.html?v=1")),
            Route::File { resource: "smsm_admin".into(), path: "html/index.html".into() }
        );
        assert_eq!(
            route("POST", "https://cfx-nui-smsm_admin/__cb/run"),
            Route::Callback { resource: "smsm_admin".into(), name: "run".into() }
        );
        assert_eq!(route("GET", "https://cfx-nui-smsm_admin/__cb/run"), Route::Refused);
        assert_eq!(
            route("GET", "https://cfx-nui-a/img/%D8%A7.png"),
            Route::File { resource: "a".into(), path: "img/ا.png".into() }
        );
    }

    #[test]
    fn pages_cannot_reach_this_computer_or_the_home_network() {
        for url in [
            "http://example.com/",
            "file:///C:/Windows/win.ini",
            "https://localhost/",
            "https://127.0.0.1:30125/",
            "https://192.168.1.1/",
            "https://169.254.169.254/latest",
            "https://[::1]/",
            "https://[fe80::1]/",
            "https://router.local/",
            "https://user@example.com/",
            "https://intranet/",
        ] {
            assert_eq!(route("GET", url), Route::Refused, "{url}");
        }
        assert_eq!(route("GET", "https://fonts.example.com/a.woff2"), Route::Web);
        assert_eq!(route("GET", "https://8.8.8.8/x"), Route::Web);
    }
}
