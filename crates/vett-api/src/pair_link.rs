//! The line `vett device pair` shows for a phone to scan or paste.

use crate::devices::{CODE_DIGITS, DEFAULT_PORT, normalize_code};

/// `vett://pair?host=192.168.1.20&port=7643&fp=<sha-256>&code=<digits>`: what a phone needs to
/// pair, as one line.
#[derive(Clone, PartialEq, Eq)]
pub struct PairLink {
    /// `host:port`.
    pub address: String,
    /// SHA-256 of the listener's certificate, 64 lowercase hex digits.
    pub fingerprint: String,
    pub code: String,
}

const LINK: &str = "vett://pair?";

impl PairLink {
    /// Reads the link, wherever it is in a pasted `text`. `None` when any part is missing or
    /// malformed.
    pub fn parse(text: &str) -> Option<Self> {
        let query = &text[text.find(LINK)? + LINK.len()..];
        let query = query.split_whitespace().next()?;
        let of = |name: &str| {
            let mut pairs = query.split('&').filter_map(|p| p.split_once('='));
            let raw = pairs.find(|(k, _)| *k == name)?.1;
            let text = percent_encoding::percent_decode_str(raw).decode_utf8();
            text.ok()
                .map(std::borrow::Cow::into_owned)
                .filter(|t| !t.is_empty())
        };
        let host = of("host")?;
        let plain = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
        let port: u16 = of("port").map_or(Some(DEFAULT_PORT), |p| p.parse().ok())?;
        let fingerprint = of("fp")?.to_ascii_lowercase();
        let hex = fingerprint.len() == 64 && fingerprint.chars().all(|c| c.is_ascii_hexdigit());
        let code = normalize_code(&of("code")?);
        (host.chars().all(plain) && hex && code.len() == CODE_DIGITS).then(|| Self {
            address: format!("{host}:{port}"),
            fingerprint,
            code,
        })
    }
}

impl std::fmt::Display for PairLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let default = DEFAULT_PORT.to_string();
        let (host, port) = self
            .address
            .rsplit_once(':')
            .unwrap_or((&self.address, &default));
        write!(
            f,
            "{LINK}host={host}&port={port}&fp={}&code={}",
            self.fingerprint, self.code
        )
    }
}

impl std::fmt::Debug for PairLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairLink")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_round_trips_and_is_found_in_pasted_text() {
        let link = PairLink {
            address: "192.168.1.20:7643".into(),
            fingerprint: "ab".repeat(32),
            code: "1234567890123456".into(),
        };
        let text = link.to_string();
        assert!(text.starts_with("vett://pair?host=192.168.1.20&port=7643&fp=abab"));
        assert_eq!(PairLink::parse(&text), Some(link.clone()));
        let pasted = format!("  open this: {text}\nthanks");
        assert_eq!(PairLink::parse(&pasted), Some(link.clone()));
        assert!(
            !format!("{link:?}").contains("1234"),
            "the code is a secret"
        );
    }

    #[test]
    fn a_link_with_a_part_missing_or_odd_is_none() {
        let fp = "ab".repeat(32);
        for bad in [
            String::new(),
            "vett://pair?".into(),
            format!("vett://pair?port=1&fp={fp}&code=1234567890123456"),
            format!("vett://pair?host=a&port=x&fp={fp}&code=1234567890123456"),
            "vett://pair?host=a&fp=abc&code=1234567890123456".into(),
            format!("vett://pair?host=a&fp={fp}&code=123"),
            format!("vett://pair?host=a%2Fb&fp={fp}&code=1234567890123456"),
            format!("https://pair?host=a&fp={fp}&code=1234567890123456"),
        ] {
            assert_eq!(PairLink::parse(&bad), None, "{bad}");
        }
        let short = format!("vett://pair?host=desk.lan&fp={fp}&code=1234-5678-9012-3456");
        assert_eq!(PairLink::parse(&short).unwrap().address, "desk.lan:7643");
    }
}
