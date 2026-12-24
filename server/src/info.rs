//! `GET /info.json` on the game port: what a launcher shows before joining.

use anyhow::{Context, Result};
use rfo_shared::{ServerDetails, MAX_PLAYERS, PROTOCOL_VERSION};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// First four bytes of a request.
pub const HTTP_GET: &[u8; 4] = b"GET ";
const MAX_REQUEST: usize = 4 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

fn text(var: &str, max_chars: usize) -> String {
    let value = std::env::var(var).unwrap_or_default();
    value.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

fn details(mut players: Vec<String>, uptime: Duration) -> ServerDetails {
    players.sort_by_key(|n| n.to_lowercase());
    let name = text("RFO_SERVER_NAME", 64);
    ServerDetails {
        name: if name.is_empty() { "RFO Server".into() } else { name },
        description: text("RFO_SERVER_DESC", 240),
        discord: text("RFO_SERVER_DISCORD", 120),
        tags: text("RFO_SERVER_TAGS", 160)
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .take(8)
            .collect(),
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: PROTOCOL_VERSION,
        players,
        max_players: MAX_PLAYERS,
        uptime_secs: uptime.as_secs(),
    }
}

/// Answers the request whose `GET ` was already read, then the connection closes.
pub async fn serve<R, W>(reader: &mut R, writer: &mut W, players: Vec<String>, uptime: Duration) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let exchange = async {
        let mut request = Vec::new();
        let mut chunk = [0u8; 512];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = reader.read(&mut chunk).await?;
            if n == 0 || request.len() + n > MAX_REQUEST {
                anyhow::bail!("malformed info request");
            }
            request.extend_from_slice(&chunk[..n]);
        }
        let path = request.split(|b| *b == b' ').next().unwrap_or_default();
        let (status, body) = if path == b"/info.json" {
            ("200 OK", serde_json::to_string(&details(players, uptime))?)
        } else {
            ("404 Not Found", "{}".to_string())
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
    };
    tokio::time::timeout(TIMEOUT, exchange).await.context("info request timeout")?
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(request: &str) -> Result<String> {
        let mut reader = request.as_bytes();
        let mut out = Vec::new();
        serve(&mut reader, &mut out, vec!["zed".into(), "Ali".into()], Duration::from_secs(9)).await?;
        Ok(String::from_utf8(out)?)
    }

    #[tokio::test]
    async fn info_lists_players_and_protocol() {
        let answer = ask("/info.json HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        let info: ServerDetails = serde_json::from_str(body).unwrap();
        assert_eq!(info.players, ["Ali", "zed"]);
        assert_eq!((info.protocol, info.max_players, info.uptime_secs), (PROTOCOL_VERSION, MAX_PLAYERS, 9));
    }

    #[tokio::test]
    async fn other_paths_and_broken_requests_get_nothing() {
        assert!(ask("/admin HTTP/1.1\r\n\r\n").await.unwrap().starts_with("HTTP/1.1 404"));
        assert!(ask("/info.json HTTP/1.1\r\n").await.is_err());
        assert!(ask(&"x".repeat(MAX_REQUEST + 1)).await.is_err());
    }
}
