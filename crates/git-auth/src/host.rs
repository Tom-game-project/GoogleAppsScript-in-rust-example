//! Thin wrappers over the host services of the `git-auth` world.

use crate::wit::gas::session::gas_session;
use crate::wit::gas::utilities::gas_utilities::{self, BinaryOrStringInput, DigestAlgorithm};
use gas_git_storage::wit::wasi::clocks::system_clock;

/// Current time (Unix epoch, milliseconds).
pub fn now_ms() -> i64 {
    let t = system_clock::now();
    t.seconds.saturating_mul(1000) + i64::from(t.nanoseconds / 1_000_000)
}

/// Email of the account the web app executes as (`Session.getEffectiveUser()`), lower-cased.
pub fn owner_email() -> String {
    gas_session::get_effective_user()
        .get_email()
        .trim()
        .to_ascii_lowercase()
}

/// Email of the Google account of the caller (`Session.getActiveUser()`), lower-cased.
///
/// For a web app executing as the owner this is only available for the owner and for users of the same
/// Google Workspace domain; it is empty for other Gmail accounts and for anonymous visitors.
pub(crate) fn google_session_email() -> Option<String> {
    let email = gas_session::get_active_user()
        .get_email()
        .trim()
        .to_ascii_lowercase();
    (!email.is_empty()).then_some(email)
}

/// Lower-case hex SHA-256 of `text` (`Utilities.computeDigest`).
pub(crate) fn sha256_hex(text: &str) -> String {
    let digest = gas_utilities::compute_digest(
        DigestAlgorithm::Sha256,
        &BinaryOrStringInput::Text(text.to_string()),
    );
    to_hex(&digest)
}

/// 32 random bytes: SHA-256 of three `Utilities.getUuid()` (version-4 UUIDs, 122 random bits each, from the
/// server's secure generator).
///
/// `wasi:random` would end up in the same place (js/wasi-random.ts is `Utilities.getUuid` + SHA-256), so this
/// uses Utilities directly instead of adding another import to the world.
fn random_block() -> Vec<u8> {
    let seed = format!(
        "{}:{}:{}",
        gas_utilities::get_uuid(),
        gas_utilities::get_uuid(),
        gas_utilities::get_uuid()
    );
    gas_utilities::compute_digest(DigestAlgorithm::Sha256, &BinaryOrStringInput::Text(seed))
}

/// `n` random bytes as lower-case hex.
pub(crate) fn random_hex(n: usize) -> String {
    let mut out = Vec::with_capacity(n + 32);
    while out.len() < n {
        out.extend(random_block());
    }
    out.truncate(n);
    to_hex(&out)
}

/// A uniformly random number in `0..bound`.
pub(crate) fn random_below(bound: u64) -> u64 {
    // Rejection sampling avoids the modulo bias.
    let zone = u64::MAX - (u64::MAX % bound);
    loop {
        let block = random_block();
        for chunk in block.chunks_exact(8) {
            let v = u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8]));
            if v < zone {
                return v % bound;
            }
        }
    }
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

/// Constant-time comparison of two secrets' digests.
pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
