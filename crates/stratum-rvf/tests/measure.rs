//! How long `pack` takes, and how large the store becomes, as the record
//! count grows: the measurement behind `MAX_RECORDS`.
//!
//! The runtime has no batch append and re-signs the whole manifest for every
//! record, so both grow with the square of the count. Ignored by default;
//! run it in release mode:
//!
//! ```console
//! cargo test -p stratum-rvf --release --test measure -- --ignored --nocapture
//! ```
#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::allow_attributes,
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "a measurement, not a product path"
)]

use std::fmt::Write as _;
use std::io::Cursor;
use std::time::Instant;

use stratum_rvf::{pack, verify, Overwrite};

#[test]
#[ignore = "a measurement; run with --release and --ignored"]
fn pack_time_and_size_by_record_count() {
    let filler = "x".repeat(300);
    for count in [500_usize, 1_000, 1_500] {
        let input = (0..count).fold(String::new(), |mut text, i| {
            writeln!(
                text,
                "{{\"namespace\":\"memory\",\"key\":\"entry-{i:05}\",\"value\":{{\"text\":\"{filler}\",\"i\":{i}}}}}"
            )
            .unwrap();
            text
        });
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("m.rvf");
        let pin = dir.path().join("m.rvf.pin");
        let started = Instant::now();
        pack(Cursor::new(input), &store, &pin, Overwrite::Refuse).unwrap();
        let pack_secs = started.elapsed().as_secs_f64();
        let started = Instant::now();
        verify(&store, &pin).unwrap();
        let verify_secs = started.elapsed().as_secs_f64();
        let size = std::fs::metadata(&store).unwrap().len();
        println!(
            "records {count:>5}: pack {pack_secs:>7.2} s, verify {verify_secs:>5.2} s, store {:>8.1} MiB",
            size as f64 / (1024.0 * 1024.0)
        );
    }
}
