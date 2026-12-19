//! Protocol version and the `Hello` / `Welcome` handshake.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The protocol version this build speaks. Bumped on any incompatible wire change
/// (renamed or removed fields, new strict enum variants, changed semantics).
pub const PROTOCOL_VERSION: u32 = 1;

/// The oldest client version this build's server still accepts.
pub const MIN_SUPPORTED_VERSION: u32 = 1;

/// Which kind of frontend a client is. Encodes as a plain string; strings other than
/// `"tui"`, `"gui"` and `"mobile"` round-trip through [`Surface::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Surface {
    /// The terminal UI.
    Tui,
    /// The desktop GUI.
    Gui,
    /// A mobile app.
    Mobile,
    /// Any other surface, by name. Never `"tui"`, `"gui"` or `"mobile"` when built with
    /// [`Surface::from`].
    Other(String),
}

impl Surface {
    /// The wire name.
    pub fn as_str(&self) -> &str {
        match self {
            Surface::Tui => "tui",
            Surface::Gui => "gui",
            Surface::Mobile => "mobile",
            Surface::Other(s) => s,
        }
    }
}

impl From<&str> for Surface {
    fn from(s: &str) -> Self {
        match s {
            "tui" => Surface::Tui,
            "gui" => Surface::Gui,
            "mobile" => Surface::Mobile,
            other => Surface::Other(other.to_owned()),
        }
    }
}

impl fmt::Display for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Surface {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Surface {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Surface::from(s.as_str()))
    }
}

/// Who is connecting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// The client's surface; decides which tab views it can render.
    pub surface: Surface,
    /// The client program's own version (free-form, for logs), e.g. `"0.4.1"`.
    pub version: String,
}

/// First message from a client. The server answers [`Welcome`] or an
/// [`ErrorCode::IncompatibleVersion`](crate::ErrorCode::IncompatibleVersion) error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The protocol version the client speaks.
    pub version: u32,
    /// The client.
    pub client: ClientInfo,
}

impl Hello {
    /// A hello at this build's [`PROTOCOL_VERSION`].
    pub fn new(client: ClientInfo) -> Self {
        Hello {
            version: PROTOCOL_VERSION,
            client,
        }
    }

    /// Server side: whether this build accepts the client's version.
    pub fn check(&self) -> Result<(), Incompatible> {
        check_version(self.version, PROTOCOL_VERSION, MIN_SUPPORTED_VERSION)
    }
}

/// Accept `peer` if it lies in `min..=ours`. Exposed for tests and for clients that check
/// a [`Welcome`] (pass the client's own bounds).
fn check_version(peer: u32, ours: u32, min: u32) -> Result<(), Incompatible> {
    if (min..=ours).contains(&peer) {
        Ok(())
    } else {
        Err(Incompatible {
            ours,
            theirs: peer,
            min_supported: min,
        })
    }
}

/// An opaque session id the server assigns in [`Welcome`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

/// The server's answer to an accepted [`Hello`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The protocol version the session runs at (the server's).
    pub version: u32,
    /// This connection's session.
    pub session: SessionId,
    /// Optional features the server offers, by name. Clients ignore names they do not
    /// know; absent means none.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl Welcome {
    /// Client side: whether this build can talk to the server's version.
    pub fn check(&self) -> Result<(), Incompatible> {
        check_version(self.version, PROTOCOL_VERSION, MIN_SUPPORTED_VERSION)
    }
}

/// The peers' protocol versions do not overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "incompatible vett protocol: peer speaks v{theirs}, this build supports v{min_supported}..=v{ours}{hint}",
    hint = if *theirs > *ours { " (upgrade this side)" } else { " (upgrade the peer)" }
)]
pub struct Incompatible {
    /// This side's [`PROTOCOL_VERSION`].
    pub ours: u32,
    /// The peer's version.
    pub theirs: u32,
    /// This side's [`MIN_SUPPORTED_VERSION`].
    pub min_supported: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_window() {
        assert!(check_version(1, 3, 1).is_ok());
        assert!(check_version(3, 3, 1).is_ok());
        let e = check_version(4, 3, 2).unwrap_err();
        assert_eq!(
            e,
            Incompatible {
                ours: 3,
                theirs: 4,
                min_supported: 2
            }
        );
        assert!(e.to_string().contains("upgrade this side"));
        assert!(
            check_version(1, 3, 2)
                .unwrap_err()
                .to_string()
                .contains("upgrade the peer")
        );
    }
}
