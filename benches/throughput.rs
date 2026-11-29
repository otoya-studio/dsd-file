//! Reading speed, as a multiple of real time, for stereo DSD64 and DSD256 in both formats.
//!
//! ```text
//! cargo bench --bench throughput
//! ```
//!
//! The files are built in memory, so the numbers show the reader's own work (DSF's bit
//! reversal and de-blocking, DSDIFF's copying), not the disk. A plain timing loop keeps the
//! crate free of dependencies; the fastest of a few runs counts.

use std::hint::black_box;
use std::time::{Duration, Instant};

use dsd_file::dff::build_dff;
use dsd_file::dsf::build_dsf;
use dsd_file::{DsdReader, Sound};

/// Seconds of audio per run.
const SECONDS: u32 = 10;
/// Runs per case; the fastest counts.
const RUNS: usize = 5;

fn main() {
    for multiple in [1u32, 4] {
        let rate = 2_822_400 * multiple;
        let bytes = (rate / 8 * SECONDS) as usize;
        let data: Vec<Vec<u8>> = (0..2)
            .map(|c| (0..bytes).map(|i| (i * 13 + c) as u8).collect())
            .collect();
        for (name, file) in [
            ("DSF", build_dsf(rate, &data, None)),
            ("DSDIFF", build_dff(rate, &data, None)),
        ] {
            let mut best = Duration::MAX;
            for _ in 0..RUNS {
                let start = Instant::now();
                let mut reader = DsdReader::new(file.as_slice()).expect("a DSD file");
                let mut total = 0usize;
                while let Some(Sound::Dsd(piece)) = reader.next_sound().expect("readable") {
                    total += black_box(piece).len();
                }
                assert_eq!(total, 2 * bytes);
                best = best.min(start.elapsed());
            }
            println!(
                "DSD{:<4} {name:<7} {:>7.0}x real time",
                64 * multiple,
                f64::from(SECONDS) / best.as_secs_f64()
            );
        }
    }
}
