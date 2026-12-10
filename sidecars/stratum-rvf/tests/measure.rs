//! How long `pack` takes, and how large the store becomes, as the record
//! count grows: the measurement behind `MAX_RECORDS`.
//!
//! The runtime has no batch append and re-signs the whole manifest for every
//! record, so both grow with the square of the count. Ignored by default;
//! run it in release mode:
//!
//! ```console
//! cargo test --release --test measure -- --ignored --nocapture
//! RVF_MEASURE_COUNTS=2000 cargo test --release --test measure -- --ignored --nocapture
//! ```
//!
//! `RVF_MEASURE_COUNTS` is a comma-separated list of record counts (default
//! `500,1000`).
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

use rvf_runtime::{CustomSegmentType, RvfOptions, RvfStore};
use stratum_rvf::{pack, verify, Overwrite, MAX_RECORDS, RECORD_SEGMENT_TYPE};

/// What `pack` does with the records, without its cap or its self-check.
fn raw_append(input: &str, path: &std::path::Path) {
    let options = RvfOptions {
        dimension: 1,
        signing: true,
        ..RvfOptions::default()
    };
    let mut store = RvfStore::create_signed(path, options, &[7_u8; 32]).unwrap();
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE).unwrap();
    for (i, line) in input.lines().enumerate() {
        let key = format!("memory\0entry-{i:05}");
        store
            .append_segment(ty, key.as_bytes(), line.as_bytes())
            .unwrap();
    }
    store.close().unwrap();
}

#[test]
#[ignore = "a measurement; run with --release and --ignored"]
fn pack_time_and_size_by_record_count() {
    let filler = "x".repeat(300);
    let counts = std::env::var("RVF_MEASURE_COUNTS").unwrap_or_else(|_| "500,1000".to_owned());
    for count in counts
        .split(',')
        .map(|c| c.trim().parse::<usize>().unwrap())
    {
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
        let verify_secs = if count <= MAX_RECORDS {
            pack(Cursor::new(input), &store, &pin, Overwrite::Refuse).unwrap();
            let pack_secs = started.elapsed().as_secs_f64();
            let started = Instant::now();
            verify(&store, &pin).unwrap();
            print!("(through pack) ");
            (pack_secs, started.elapsed().as_secs_f64())
        } else {
            // Over the cap `pack` refuses, so this appends through the
            // runtime exactly as `pack` does, to measure what the cap avoids.
            raw_append(&input, &store);
            print!("(runtime only, over the cap; no verify) ");
            (started.elapsed().as_secs_f64(), 0.0)
        };
        let (pack_secs, verify_secs) = verify_secs;
        let size = std::fs::metadata(&store).unwrap().len();
        println!(
            "records {count:>5}: pack {pack_secs:>7.2} s, verify {verify_secs:>5.2} s, store {:>8.1} MiB",
            size as f64 / (1024.0 * 1024.0)
        );
    }
}
