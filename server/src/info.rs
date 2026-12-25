//! Plain HTTP on the game port, for launchers: `GET /info.json` shows a server without joining it,
//! `POST /launcher` is `hub.rs`.

use anyhow::{Context, Result};
use rfo_shared::{screen_colors, ServerDetails, MAX_PLAYERS, PROTOCOL_VERSION};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_HEAD: usize = 4 * 1024;
const MAX_BODY: usize = 8 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Whether a connection starts as HTTP, and whether it is a POST. As a frame length either word would
/// be over a gigabyte or half of one, so no game client sends it.
pub fn is_http(prefix: &[u8; 4]) -> Option<bool> {
    match prefix {
        b"GET " => Some(false),
        b"POST" => Some(true),
        _ => None,
    }
}

pub fn text(var: &str, max_chars: usize) -> String {
    let value = std::env::var(var).unwrap_or_default();
    value.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

fn list(value: &str, separator: char, max: usize) -> Vec<String> {
    value.split(separator).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).take(max).collect()
}

pub fn details(mut players: Vec<String>, uptime: Duration, accounts: String) -> ServerDetails {
    players.sort_by_key(|n| n.to_lowercase());
    let name = text("RFO_SERVER_NAME", 64);
    ServerDetails {
        name: if name.is_empty() { "RFO Server".into() } else { name },
        description: text("RFO_SERVER_DESC", 240),
        discord: text("RFO_SERVER_DISCORD", 120),
        tags: list(&text("RFO_SERVER_TAGS", 160), ',', 8),
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: PROTOCOL_VERSION,
        players,
        max_players: MAX_PLAYERS,
        uptime_secs: uptime.as_secs(),
        accounts,
        title: text("RFO_SERVER_TITLE", 60),
        // Commas belong to the sentences.
        tips: list(&text("RFO_SERVER_TIPS", 1000), '|', 6),
        colors: screen_colors(text("RFO_SERVER_COLORS", 60).split(',')),
    }
}

#[derive(Debug, PartialEq)]
pub struct Request {
    pub path: String,
    pub body: Vec<u8>,
}

/// Reads what follows the four bytes `is_http` looked at.
pub async fn read_request<R: AsyncRead + Unpin>(reader: &mut R, post: bool) -> Result<Request> {
    let read = async {
        let mut got = Vec::new();
        let mut chunk = [0u8; 1024];
        let head_end = loop {
            if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            let n = reader.read(&mut chunk).await?;
            anyhow::ensure!(n > 0 && got.len() + n <= MAX_HEAD + MAX_BODY, "malformed request");
            got.extend_from_slice(&chunk[..n]);
        };
        anyhow::ensure!(head_end <= MAX_HEAD, "malformed request");
        let mut body = got.split_off(head_end + 4);
        let head = String::from_utf8_lossy(&got).into_owned();
        let length = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        anyhow::ensure!(length <= MAX_BODY, "request too large");
        while post && body.len() < length {
            let n = reader.read(&mut chunk).await?;
            anyhow::ensure!(n > 0, "request cut off");
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(if post { length } else { 0 });
        let path = head.split_whitespace().next().unwrap_or_default().to_string();
        Ok(Request { path, body })
    };
    tokio::time::timeout(READ_TIMEOUT, read).await.context("request timeout")?
}

/// Without a body: there is nothing at that path.
pub async fn reply<W: AsyncWrite + Unpin>(writer: &mut W, body: Option<String>) -> Result<()> {
    let (status, body) = match body {
        Some(body) => ("200 OK", body),
        None => ("404 Not Found", "{}".to_string()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(head.as_bytes()).await?;
    writer.write_all(body.as_bytes()).await?;
    writer.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read(text: &str, post: bool) -> Result<Request> {
        read_request(&mut text.as_bytes(), post).await
    }

    #[tokio::test]
    async fn info_lists_players_and_protocol() {
        assert_eq!(read("/info.json HTTP/1.1\r\nHost: x\r\n\r\n", false).await.unwrap().path, "/info.json");
        let details = details(vec!["zed".into(), "Ali".into()], Duration::from_secs(9), "realm".into());
        let mut out = Vec::new();
        reply(&mut out, Some(serde_json::to_string(&details).unwrap())).await.unwrap();
        let answer = String::from_utf8(out).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        let info: ServerDetails = serde_json::from_str(body).unwrap();
        assert_eq!(info.players, ["Ali", "zed"]);
        assert_eq!((info.protocol, info.max_players, info.uptime_secs), (PROTOCOL_VERSION, MAX_PLAYERS, 9));
        assert_eq!(info.accounts, "realm");
    }

    #[test]
    fn the_loading_screen_comes_from_the_operators_settings() {
        for (var, value) in [
            ("RFO_SERVER_TITLE", " ليالي فايس "),
            ("RFO_SERVER_TIPS", "Press T, then type | | second|3|4|5|6|7"),
            ("RFO_SERVER_COLORS", "#0b2a3c, teal, #FFE066, #000000"),
        ] {
            std::env::set_var(var, value);
        }
        let set = details(vec![], Duration::ZERO, String::new());
        for var in ["RFO_SERVER_TITLE", "RFO_SERVER_TIPS", "RFO_SERVER_COLORS"] {
            std::env::remove_var(var);
        }
        assert_eq!(set.title, "ليالي فايس");
        assert_eq!(set.tips, ["Press T, then type", "second", "3", "4", "5", "6"]);
        assert_eq!(set.colors, ["#0b2a3c", "", "#FFE066"]);
        let plain = details(vec![], Duration::ZERO, String::new());
        assert!(plain.title.is_empty() && plain.tips.is_empty() && plain.colors.is_empty());
    }

    #[tokio::test]
    async fn a_body_is_read_whole_and_never_more_than_allowed() {
        let (mut far, mut near) = tokio::io::duplex(8);
        let send = tokio::spawn(async move {
            far.write_all(b" /launcher HTTP/1.1\r\ncontent-length: 11\r\n\r\nhello world, more").await.ok();
        });
        let got = read_request(&mut near, true).await.unwrap();
        assert_eq!((got.path.as_str(), got.body.as_slice()), ("/launcher", b"hello world".as_slice()));
        drop(near);
        send.await.unwrap();
        assert!(read(&format!("/launcher HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1), true).await.is_err());
        assert!(read("/launcher HTTP/1.1\r\nContent-Length: 5\r\n\r\nab", true).await.is_err());
        assert!(read("/info.json HTTP/1.1\r\n", false).await.is_err());
        assert!(read(&"x".repeat(MAX_HEAD + MAX_BODY + 1), false).await.is_err());
    }

    #[tokio::test]
    async fn other_paths_get_nothing() {
        let mut out = Vec::new();
        reply(&mut out, None).await.unwrap();
        assert!(out.starts_with(b"HTTP/1.1 404"));
        assert_eq!((is_http(b"GET "), is_http(b"POST"), is_http(&[90, 0, 0, 0])), (Some(false), Some(true), None));
    }
}
