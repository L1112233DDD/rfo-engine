//! What must not stand in the problem report, which is meant to be pasted to someone else.

use std::net::{Ipv4Addr, Ipv6Addr};

/// As long as an address gets: IPv6 with an IPv4 address at its end.
const LONGEST: usize = 45;

/// Hides every IPv4 and IPv6 address. Those of `servers` (`host:port`) are named as such.
pub fn hide_addresses(line: &str, servers: &[&str]) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut rest, mut before) = (line, None);
    while let Some(c) = rest.chars().next() {
        let len = address_at(rest, before);
        if len == 0 {
            out.push(c);
            before = Some(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (address, tail) = rest.split_at(len);
        let known = servers.iter().any(|s| s.rsplit_once(':').map_or(*s, |x| x.0) == address);
        out.push_str(if known { "<server>" } else { "<address>" });
        before = address.chars().last();
        rest = tail;
    }
    out
}

/// The length of the address `text` starts with, or 0. `before` is the character in front of it.
fn address_at(text: &str, before: Option<char>) -> usize {
    let bytes = text.as_bytes();
    let run = |allowed: fn(&u8) -> bool| bytes.iter().take(LONGEST).take_while(|b| allowed(b)).count();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if !before.is_some_and(word) {
        // `a::b` in the middle of a word is a path in the program, and a time has colons as well.
        let whole = |len: &usize| !text[*len..].starts_with(word) && text[..*len].parse::<Ipv6Addr>().is_ok();
        if let Some(len) = (2..=run(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))).rev().find(whole) {
            return len;
        }
    }
    if before.is_some_and(|c| c.is_ascii_digit()) {
        return 0;
    }
    let whole = |len: &usize| {
        !text[*len..].starts_with(|c: char| c.is_ascii_digit()) && text[..*len].parse::<Ipv4Addr>().is_ok()
    };
    (7..=run(|b| b.is_ascii_digit() || *b == b'.').min(15)).rev().find(whole).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_address_of_a_player_is_left() {
        for (line, want) in [
            ("[server] Bob (id) joined from 203.0.113.9:5000", "[server] Bob (id) joined from <address>:5000"),
            ("[server] INFO incoming [2001:db8::9]:5000", "[server] INFO incoming [<address>]:5000"),
            ("[+] Bob (203.0.113.9) [role=player] joined", "[+] Bob (<address>) [role=player] joined"),
            ("203.0.113.9:5000: hello handshake timeout", "<address>:5000: hello handshake timeout"),
            ("ip=2001:db8:1:2:3:4:5:6, 2001:DB8::, and 10.0.0.7.", "ip=<address>, <address>, and <address>."),
            ("::ffff:203.0.113.9 [fe80::1%12]:7 addr:::1", "<address> [<address>%12]:7 addr:<address>"),
            ("x203.0.113.9y عادل203.0.113.9", "x<address>y عادل<address>"),
            ("http://203.0.113.9:30121/", "http://<address>:30121/"),
        ] {
            assert_eq!(hide_addresses(line, &[]), want, "{line}");
        }
    }

    #[test]
    fn the_rest_of_a_line_stays_as_it_is() {
        for line in [
            "",
            "2026-12-25T10:11:12.123456Z  INFO rfo_server::hub: at 10:11:12, version 0.2.9",
            "Windows 10.0.26300.1, exit code 0xc0000005, 300.1.2.3",
            "std::fs::read 7f3a2b1c-5d6e-4f70-8a9b-0c1d2e3f4a5b عادل: مرحبا",
        ] {
            assert_eq!(hide_addresses(line, &[]), line);
        }
    }

    #[test]
    fn a_saved_server_is_told_from_a_player() {
        let servers = ["203.0.113.7:30120", "play.example.com:30120"];
        let line = "joining 203.0.113.7:30120, joined from 203.0.113.70:1";
        assert_eq!(hide_addresses(line, &servers), "joining <server>:30120, joined from <address>:1");
    }
}
