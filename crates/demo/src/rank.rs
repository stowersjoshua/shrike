//! Keys for the shared manual order: fixed-length hex text, larger means higher up.

const TOP: u128 = 0xf000_0000_0000_0000_0000_0000;
const GAP: u128 = 1 << 64;

/// The key of the n-th task from the top.
pub(crate) fn nth(n: u64) -> String {
    format!("{:024x}", TOP.saturating_sub(GAP * u128::from(n)))
}
