//! A fingerprint of the running executable. The workspace version only changes on release,
//! so two different builds of one version would otherwise look identical to the handshake.
//! The daemon is the same `vett` binary as the client, so both compute comparable values.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::OnceLock;

/// Header carrying the fingerprint, next to `x-vett-version`.
pub const BUILD_HEADER: &str = "x-vett-build";

const EDGE: usize = 1 << 20;
const EDGE_LEN: u64 = EDGE as u64;
const SAMPLES: u64 = 256;
const SAMPLE_LEN: usize = 4096;

/// Fingerprint of this process's executable (computed once). `unknown` when the executable
/// cannot be read.
pub fn fingerprint() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        std::env::current_exe()
            .and_then(|p| hash_file(&p))
            .map_or_else(|_| "unknown".to_string(), |h| format!("{h:016x}"))
    })
}

fn mix(h: &mut u64, bytes: &[u8]) {
    // FNV-1a over 8-byte words: fast enough for a few MiB, and not cryptographic on purpose.
    for chunk in bytes.chunks(8) {
        let mut w = [0u8; 8];
        w[..chunk.len()].copy_from_slice(chunk);
        *h = (*h ^ u64::from_le_bytes(w)).wrapping_mul(0x0000_0100_0000_01b3);
        *h ^= *h >> 29;
    }
}

/// Length plus the head, the tail and evenly spaced samples of the file. A relink changes the
/// length or the build id in the head, and code changes shift the sampled sections.
fn hash_file(path: &std::path::Path) -> std::io::Result<u64> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ len;
    let mut buf = vec![0u8; EDGE];
    let n = f.read(&mut buf)?;
    mix(&mut h, &buf[..n]);
    if len > 2 * EDGE_LEN {
        f.seek(SeekFrom::Start(len - EDGE_LEN))?;
        f.read_exact(&mut buf)?;
        mix(&mut h, &buf);
        let span = len - 2 * EDGE_LEN;
        let mut small = [0u8; SAMPLE_LEN];
        for i in 0..SAMPLES {
            f.seek(SeekFrom::Start(EDGE_LEN + span / SAMPLES * i))?;
            let n = f.read(&mut small)?;
            mix(&mut h, &small[..n]);
        }
    }
    Ok(h)
}

/// Whether the daemon's build is ours. A daemon that sent no fingerprint is a different
/// build, like an M1 daemon without a version.
pub fn same_build(ours: &str, theirs: Option<&str>) -> bool {
    theirs == Some(ours)
}

#[cfg(test)]
mod tests {
    use super::{fingerprint, same_build};

    #[test]
    fn same_different_and_missing() {
        assert!(same_build("abc", Some("abc")));
        assert!(!same_build("abc", Some("abd")));
        assert!(!same_build("abc", None));
    }

    #[test]
    fn the_fingerprint_is_stable_and_nonempty() {
        assert_eq!(fingerprint(), fingerprint());
        assert_eq!(fingerprint().len(), 16);
    }
}
