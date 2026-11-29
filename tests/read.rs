//! The public API on files written by the crate's own writers (feature `write`): both formats
//! come out in the same layout, DST frames come out as stored, and files cut short or broken
//! end or fail instead of panicking.

use std::io;

use dsd_file::dff::{build_dff, build_dst_dff};
use dsd_file::dsf::build_dsf;
use dsd_file::{Container, DsdReader, Error, Sound, DSD_SILENCE};

/// Channel `c`'s bytes, MSB first: a pattern that differs per channel and position.
fn channel(c: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + c * 31) as u8).collect()
}

/// Everything a reader yields as plain DSD, concatenated.
fn read_all(file: &[u8]) -> Result<Vec<u8>, Error> {
    let mut reader = DsdReader::new(file)?;
    let mut out = Vec::new();
    while let Some(sound) = reader.next_sound()? {
        match sound {
            Sound::Dsd(bytes) => out.extend_from_slice(bytes),
            Sound::Dst(_) => panic!("plain file yielded a DST frame"),
        }
    }
    Ok(out)
}

fn interleaved(channels: &[Vec<u8>]) -> Vec<u8> {
    let len = channels[0].len();
    (0..len)
        .flat_map(|i| channels.iter().map(move |c| c[i]))
        .collect()
}

#[test]
fn dsf_and_dsdiff_yield_the_same_bytes() {
    for count in [1usize, 2, 6] {
        // Not a whole number of DSF blocks, so the last block's padding must be cut off.
        let msb: Vec<Vec<u8>> = (0..count).map(|c| channel(c, 10_000)).collect();
        let lsb: Vec<Vec<u8>> = msb
            .iter()
            .map(|c| c.iter().map(|b| b.reverse_bits()).collect())
            .collect();
        let expected = interleaved(&msb);
        let dsf = build_dsf(5_644_800, &lsb, Some(b"ID3\x04\0\0\0\0\0\0"));
        let dff = build_dff(5_644_800, &msb, Some(b"ID3\x04\0\0\0\0\0\0"));
        assert_eq!(read_all(&dsf).unwrap(), expected, "DSF, {count} channels");
        assert_eq!(
            read_all(&dff).unwrap(),
            expected,
            "DSDIFF, {count} channels"
        );
    }
}

#[test]
fn reports_the_header() {
    let data = vec![channel(0, 4096), channel(1, 4096)];
    let reader = DsdReader::new(io::Cursor::new(build_dsf(2_822_400, &data, None))).unwrap();
    assert_eq!(reader.channels(), 2);
    assert_eq!(reader.sample_rate(), 2_822_400);
    assert_eq!(reader.sample_count(), 4096 * 8);
    assert!(!reader.is_dst());
    assert!(matches!(reader.container(), Container::Dsf(_)));
    let reader = DsdReader::new(io::Cursor::new(build_dff(2_822_400, &data, None))).unwrap();
    assert_eq!(reader.sample_count(), 4096 * 8);
    assert!(matches!(reader.container(), Container::Dff(_)));
}

#[test]
fn dst_frames_come_out_as_stored() {
    let frames = vec![vec![0x00, 0x11, 0x22], vec![0x80; 4], vec![0x01]];
    let file = build_dst_dff(2_822_400, 2, &frames, Some(b"ID3\x04\0\0\0\0\0\0"));
    let mut reader = DsdReader::new(file.as_slice()).unwrap();
    assert!(reader.is_dst());
    assert_eq!(reader.sample_count(), 3 * 37_632);
    let mut seen = Vec::new();
    while let Some(sound) = reader.next_sound().unwrap() {
        match sound {
            Sound::Dst(frame) => seen.push(frame.to_vec()),
            Sound::Dsd(_) => panic!("DST file yielded plain DSD"),
        }
    }
    // The DSTC checksum chunks between the frames and the ID3 chunk behind are skipped.
    assert_eq!(seen, frames);
}

#[test]
fn a_dst_frame_too_large_for_its_rate_is_refused() {
    let frames = vec![vec![0u8; 3 * 9408]];
    let file = build_dst_dff(2_822_400, 2, &frames, None);
    let mut reader = DsdReader::new(file.as_slice()).unwrap();
    assert!(matches!(reader.next_sound(), Err(Error::Invalid { .. })));
}

#[test]
fn a_file_cut_short_ends_at_its_last_whole_piece() {
    let msb = vec![channel(0, 9000), channel(1, 9000)];
    let lsb: Vec<Vec<u8>> = msb
        .iter()
        .map(|c| c.iter().map(|b| b.reverse_bits()).collect())
        .collect();
    let dsf = build_dsf(2_822_400, &lsb, None);
    // Header plus one whole block of both channels, and a few bytes of the next.
    let cut = &dsf[..92 + 2 * 4096 + 100];
    assert_eq!(read_all(cut).unwrap(), interleaved(&msb)[..2 * 4096]);
    let dff = build_dff(2_822_400, &msb, None);
    let cut = &dff[..dff.len() - 3];
    assert_eq!(read_all(cut).unwrap().len(), 2 * 9000 - 4);
    let frames = vec![vec![0x00, 0x11, 0x22], vec![0x80; 40]];
    let dst = build_dst_dff(2_822_400, 2, &frames, None);
    let mut reader = DsdReader::new(&dst[..dst.len() - 30]).unwrap();
    assert_eq!(
        reader.next_sound().unwrap(),
        Some(Sound::Dst(&[0x00, 0x11, 0x22]))
    );
    assert_eq!(reader.next_sound().unwrap(), None);
}

#[test]
fn the_padding_of_the_last_dsf_block_is_dsd_silence() {
    let file = build_dsf(2_822_400, &[vec![0xFF; 10]], None);
    assert!(file[92 + 10..92 + 4096].iter().all(|&b| b == DSD_SILENCE));
    assert_eq!(read_all(&file).unwrap(), vec![0xFF; 10]);
}

#[test]
fn other_files_are_refused() {
    assert!(matches!(
        DsdReader::new(b"RIFF\0\0\0\0WAVE".as_slice()),
        Err(Error::UnknownFormat)
    ));
    assert!(matches!(
        DsdReader::new(b"DS".as_slice()),
        Err(Error::Io(_))
    ));
    assert!(matches!(
        DsdReader::new([b"DSD ".as_slice(), &[0; 88]].concat().as_slice()),
        Err(Error::Invalid { .. })
    ));
    // As an io::Error: InvalidData with the same message.
    let error: io::Error = Error::UnknownFormat.into();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "not a DSF or DSDIFF file");
}

#[test]
fn damaged_files_never_panic() {
    let msb = vec![channel(0, 5000), channel(1, 5000)];
    let files = [
        build_dsf(2_822_400, &msb, None),
        build_dff(2_822_400, &msb, None),
        build_dst_dff(2_822_400, 2, &[vec![0x00; 50], vec![0x80; 9]], None),
    ];
    for file in files {
        for at in (0..file.len().min(400)).step_by(3) {
            for value in [0x00, 0xFF, 0x7F] {
                let mut broken = file.clone();
                broken[at] = value;
                if let Ok(mut reader) = DsdReader::new(broken.as_slice()) {
                    while let Ok(Some(_)) = reader.next_sound() {}
                }
            }
        }
    }
}
