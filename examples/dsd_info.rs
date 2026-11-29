//! Prints a DSD file's format, rate, channels and length, and checks that its sound data
//! reads to the end.
//!
//! ```text
//! cargo run --example dsd_info -- input.dsf
//! ```

use std::error::Error;
use std::fs::File;
use std::io::BufReader;

use dsd_file::{Container, DsdReader, Sound};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: dsd_info <file.dsf|file.dff>")?;
    let mut reader = DsdReader::new(BufReader::new(File::open(&path)?))?;
    let format = match reader.container() {
        Container::Dsf(_) => "DSF",
        Container::Dff(_) if reader.is_dst() => "DSDIFF, DST-compressed",
        Container::Dff(_) => "DSDIFF",
    };
    let rate = reader.sample_rate();
    println!(
        "{path}: {format}, DSD{} ({rate} Hz), {} channels, {:.1} s",
        rate / 44_100,
        reader.channels(),
        reader.sample_count() as f64 / f64::from(rate),
    );
    let (mut bytes, mut frames) = (0u64, 0u64);
    while let Some(sound) = reader.next_sound()? {
        match sound {
            Sound::Dsd(data) => bytes += data.len() as u64,
            Sound::Dst(_) => frames += 1,
        }
    }
    if frames > 0 {
        println!("read {frames} DST frames");
    } else {
        println!("read {bytes} bytes of DSD");
    }
    Ok(())
}
