//! One-time pairing codes: 16 random digits, valid five minutes, single use,
//! in memory only. Five wrong proofs close pairing until the next
//! `vett device pair`. The device never sends the code itself, only
//! `vett_api::pair_proof` of it over the certificate it saw.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Scope;
use vett_api::{CODE_DIGITS, ProofRole, pair_proof};

pub const CODE_TTL: Duration = Duration::from_secs(5 * 60);
pub const MAX_FAILURES: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    /// No pairing open, or it expired, was used, or was closed after failures,
    /// or the proof is wrong. Deliberately one error: a guesser learns nothing.
    #[error("no pairing is open with this code; run `vett device pair` again")]
    Refused,
}

/// What `vett device pair` asked for, handed over when the code is redeemed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub name: Option<String>,
    pub scope: Scope,
    /// The daemon's proof back to the device.
    pub proof: String,
}

struct Pending {
    code: String,
    name: Option<String>,
    scope: Scope,
    expires: Instant,
    failures: u32,
}

#[derive(Default)]
pub struct Pairing {
    pending: Mutex<Option<Pending>>,
}

impl Pairing {
    /// Opens pairing (replacing any open one) and returns its code.
    pub fn start(&self, name: Option<String>, scope: Scope) -> String {
        self.start_at(name, scope, Instant::now())
    }

    /// Checks the device's proof against our certificate's fingerprint and,
    /// if it matches, spends the code.
    pub fn redeem(&self, proof: &str, fingerprint_hex: &str) -> Result<Opened, PairingError> {
        self.redeem_at(proof, fingerprint_hex, Instant::now())
    }

    /// Closes pairing, if it is open.
    pub fn cancel(&self) {
        *self.lock() = None;
    }

    fn start_at(&self, name: Option<String>, scope: Scope, now: Instant) -> String {
        *self.lock() = Some(Pending {
            code: random_digits(CODE_DIGITS),
            name,
            scope,
            expires: now + CODE_TTL,
            failures: 0,
        });
        self.lock()
            .as_ref()
            .map(|p| p.code.clone())
            .unwrap_or_default()
    }

    fn redeem_at(&self, proof: &str, fp: &str, now: Instant) -> Result<Opened, PairingError> {
        let mut pending = self.lock();
        let Some(open) = pending.as_mut() else {
            return Err(PairingError::Refused);
        };
        if now >= open.expires {
            *pending = None;
            return Err(PairingError::Refused);
        }
        let expected = pair_proof(ProofRole::Device, &open.code, fp);
        if !constant_time_eq(expected.as_bytes(), proof.to_ascii_lowercase().as_bytes()) {
            open.failures += 1;
            if open.failures >= MAX_FAILURES {
                tracing::warn!("closed device pairing after {MAX_FAILURES} wrong proofs");
                *pending = None;
            }
            return Err(PairingError::Refused);
        }
        let open = pending.take().expect("checked above");
        Ok(Opened {
            proof: pair_proof(ProofRole::Daemon, &open.code, fp),
            name: open.name,
            scope: open.scope,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Pending>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `n` uniformly random decimal digits from the OS's CSPRNG.
fn random_digits(n: usize) -> String {
    let mut out = String::with_capacity(n);
    while out.len() < n {
        let mut b = [0u8; 1];
        getrandom::fill(&mut b).expect("the OS random number generator works");
        // 250 = 25 * 10: rejecting 250..=255 keeps every digit equally likely.
        if b[0] < 250 {
            out.push(char::from(b'0' + b[0] % 10));
        }
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "ab12";

    fn proof(code: &str) -> String {
        pair_proof(ProofRole::Device, code, FP)
    }

    #[test]
    fn a_code_works_once_and_answers_with_the_daemons_proof() {
        let p = Pairing::default();
        let code = p.start(Some("Pixel".into()), Scope::Write);
        assert_eq!(code.len(), CODE_DIGITS);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
        let opened = p.redeem(&proof(&code), FP).unwrap();
        assert_eq!(opened.name.as_deref(), Some("Pixel"));
        assert_eq!(opened.scope, Scope::Write);
        assert_eq!(opened.proof, pair_proof(ProofRole::Daemon, &code, FP));
        assert_eq!(p.redeem(&proof(&code), FP), Err(PairingError::Refused));
    }

    #[test]
    fn a_proof_over_another_certificate_is_refused() {
        // What a man in the middle with its own certificate would send.
        let p = Pairing::default();
        let code = p.start(None, Scope::Read);
        let relayed = pair_proof(ProofRole::Device, &code, "ffff");
        assert_eq!(p.redeem(&relayed, FP), Err(PairingError::Refused));
    }

    #[test]
    fn nothing_open_refuses() {
        assert_eq!(
            Pairing::default().redeem("x", FP),
            Err(PairingError::Refused)
        );
    }

    #[test]
    fn a_code_expires() {
        let p = Pairing::default();
        let now = Instant::now();
        let code = p.start_at(None, Scope::Read, now);
        assert_eq!(
            p.redeem_at(&proof(&code), FP, now + CODE_TTL),
            Err(PairingError::Refused)
        );
    }

    #[test]
    fn wrong_proofs_close_pairing() {
        let p = Pairing::default();
        let code = p.start(None, Scope::Read);
        for _ in 0..MAX_FAILURES {
            assert_eq!(p.redeem("guess", FP), Err(PairingError::Refused));
        }
        assert_eq!(p.redeem(&proof(&code), FP), Err(PairingError::Refused));
    }

    #[test]
    fn a_new_pairing_replaces_the_old_code() {
        let p = Pairing::default();
        let old = p.start(None, Scope::Read);
        let new = p.start(None, Scope::Read);
        assert_eq!(p.redeem(&proof(&old), FP), Err(PairingError::Refused));
        assert!(p.redeem(&proof(&new), FP).is_ok());
    }
}
