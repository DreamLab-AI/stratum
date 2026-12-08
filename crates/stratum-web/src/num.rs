//! Conversions between JavaScript's numbers and Rust's integers.
//!
//! JavaScript has one number type, a 64-bit float. Rust has no lossless
//! conversion to or from it for 64-bit integers, so the casts live here,
//! once, each with the reason it is sound for the values this crate passes.

/// Converts a JavaScript number that is a count (a file's length, a time
/// in milliseconds) to an integer. Anything that is not a finite,
/// non-negative number is 0.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is checked finite and non-negative; a float-to-integer `as` saturates"
)]
pub(crate) fn whole(value: f64) -> u64 {
    if value.is_finite() && value >= 0.0 {
        value as u64
    } else {
        0
    }
}

/// Converts a byte offset to a JavaScript number. Offsets here are within
/// a file of at most 50 MiB, far below the 2^53 a float holds exactly.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "offsets are below 2^53, which a 64-bit float represents exactly"
)]
pub(crate) fn float(value: u64) -> f64 {
    value as f64
}

/// Returns the current time in Unix seconds, from the browser's clock.
pub(crate) fn now_secs() -> u64 {
    whole(js_sys::Date::now()) / 1000
}

/// Returns how many seconds the browser's clock is ahead of an HTTP `Date`
/// value, or `None` when the value is not a date.
pub(crate) fn clock_ahead_secs(date: &str) -> Option<i64> {
    let theirs = js_sys::Date::parse(date);
    if !theirs.is_finite() {
        return None;
    }
    let ours = i64::try_from(now_secs()).ok()?;
    let theirs = i64::try_from(whole(theirs) / 1000).ok()?;
    Some(ours - theirs)
}
