//! The DSF header (Sony's DSD Stream File, `.dsf`).
//!
//! Layout: `DSD ` chunk (28 bytes) → `fmt ` chunk (52 bytes) → `data` chunk (12-byte
//! header + samples) → optional ID3v2 tag at `metadata_offset`. Samples are stored
//! block-interleaved per channel (`block_size` bytes per channel and block) and
//! LSB-first within each byte (for 1-bit DSD).

use std::io::Read;

use crate::{Error, Format};

/// Size of the `DSD ` chunk.
pub const DSD_CHUNK_SIZE: u64 = 28;
/// Size of the `fmt ` chunk.
pub const FMT_CHUNK_SIZE: u64 = 52;
/// Offset of the first sample byte.
pub const DATA_OFFSET: u64 = DSD_CHUNK_SIZE + FMT_CHUNK_SIZE + 12;
/// Largest block size per channel [`read_header`] accepts. The format fixes it at 4096; a
/// player holds one block per channel in memory, so a broken or hostile file that names a
/// block of gigabytes is refused instead .
pub const MAX_BLOCK_SIZE: u32 = 64 * 1024;

/// Parsed DSF header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsfHeader {
    /// Total file size in bytes.
    pub file_size: u64,
    /// Offset of the ID3v2 metadata chunk (0 = none).
    pub metadata_offset: u64,
    /// Channel count.
    pub channels: u32,
    /// 1-bit sampling frequency in Hz (2822400 = DSD64).
    pub sample_rate: u32,
    /// The bit order of the samples: 1 = the earliest bit of each byte its least significant
    /// (nearly every file), 8 = its most significant.
    pub bits_per_sample: u32,
    /// Samples per channel.
    pub sample_count: u64,
    /// Block size per channel in bytes (normally 4096).
    pub block_size: u32,
    /// Size of the sample data in bytes.
    pub data_size: u64,
}

impl DsfHeader {
    /// Playback duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.sample_count as f64 / f64::from(self.sample_rate)
        }
    }

    /// Bytes of payload (excluding block padding) per channel: eight samples a byte, whatever
    /// the bit order.
    pub fn payload_bytes_per_channel(&self) -> u64 {
        self.sample_count.div_ceil(8)
    }
}

fn invalid(reason: &'static str) -> Error {
    Error::Invalid {
        format: Format::Dsf,
        reason,
    }
}

fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Reads and validates the DSF header (consumes exactly [`DATA_OFFSET`] bytes); the reader
/// then stands at the first sample byte.
///
/// # Errors
///
/// [`Error::Invalid`] for anything but a DSF file of 1-bit DSD (format id 0) with 1 to 6
/// channels and a block size of at most [`MAX_BLOCK_SIZE`]; [`Error::Io`] when reading fails
/// or the file ends inside the header.
pub fn read_header(reader: &mut impl Read) -> Result<DsfHeader, Error> {
    let mut buf = [0u8; DATA_OFFSET as usize];
    reader.read_exact(&mut buf)?;
    if &buf[0..4] != b"DSD " || u64_le(&buf[4..12]) != DSD_CHUNK_SIZE {
        return Err(invalid("missing DSD chunk"));
    }
    let fmt = &buf[28..80];
    if &fmt[0..4] != b"fmt " || u64_le(&fmt[4..12]) != FMT_CHUNK_SIZE {
        return Err(invalid("missing fmt chunk"));
    }
    if u32_le(&fmt[16..20]) != 0 {
        return Err(invalid("unsupported format id (only DSD raw)"));
    }
    let header = DsfHeader {
        file_size: u64_le(&buf[12..20]),
        metadata_offset: u64_le(&buf[20..28]),
        channels: u32_le(&fmt[24..28]),
        sample_rate: u32_le(&fmt[28..32]),
        bits_per_sample: u32_le(&fmt[32..36]),
        sample_count: u64_le(&fmt[36..44]),
        block_size: u32_le(&fmt[44..48]),
        data_size: 0,
    };
    let data = &buf[80..92];
    if &data[0..4] != b"data" {
        return Err(invalid("missing data chunk"));
    }
    if !(1..=6).contains(&header.channels)
        || !matches!(header.bits_per_sample, 1 | 8)
        || header.block_size == 0
        || header.block_size > MAX_BLOCK_SIZE
        || header.sample_rate == 0
    {
        return Err(invalid(
            "unsupported channel count, bit depth or block size",
        ));
    }
    Ok(DsfHeader {
        data_size: u64_le(&data[4..12]).saturating_sub(12),
        ..header
    })
}

/// Builds a DSF file in memory (tests and fixtures): blocks of 4096 bytes per channel, the
/// last padded with [`DSD_SILENCE`](crate::DSD_SILENCE), and `id3` behind the sound data.
/// `channel_data[c]` are channel `c`'s bytes in DSF's order, the earliest bit of each byte
/// its least significant; all channels as long as the first.
///
/// Only with the feature `write`.
#[cfg(any(test, feature = "write"))]
pub fn build_dsf(sample_rate: u32, channel_data: &[Vec<u8>], id3: Option<&[u8]>) -> Vec<u8> {
    let block = 4096usize;
    let channels = channel_data.len();
    let per_channel = channel_data.first().map_or(0, Vec::len);
    let blocks = per_channel.div_ceil(block).max(1);
    let data_len = blocks * block * channels;
    let mut out = Vec::new();
    let total = DATA_OFFSET as usize + data_len + id3.map_or(0, <[u8]>::len);
    let metadata_offset = if id3.is_some() {
        (DATA_OFFSET as usize + data_len) as u64
    } else {
        0
    };
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&DSD_CHUNK_SIZE.to_le_bytes());
    out.extend_from_slice(&(total as u64).to_le_bytes());
    out.extend_from_slice(&metadata_offset.to_le_bytes());
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&FMT_CHUNK_SIZE.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // format version
    out.extend_from_slice(&0u32.to_le_bytes()); // DSD raw
    out.extend_from_slice(&(if channels == 1 { 1u32 } else { 2 }).to_le_bytes()); // channel type
    out.extend_from_slice(&(channels as u32).to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // bits per sample
    out.extend_from_slice(&((per_channel * 8) as u64).to_le_bytes());
    out.extend_from_slice(&(block as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    out.extend_from_slice(b"data");
    out.extend_from_slice(&((data_len + 12) as u64).to_le_bytes());
    for b in 0..blocks {
        for data in channel_data {
            let start = b * block;
            let chunk = data
                .get(start..(start + block).min(data.len()))
                .unwrap_or(&[]);
            out.extend_from_slice(chunk);
            out.resize(out.len() + (block - chunk.len()), crate::DSD_SILENCE);
        }
    }
    if let Some(tag) = id3 {
        out.extend_from_slice(tag);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let data = vec![vec![0xAAu8; 5000], vec![0x55u8; 5000]];
        let file = build_dsf(5_644_800, &data, Some(b"ID3\x03\x00\x00\x00\x00\x00\x00"));
        let header = read_header(&mut file.as_slice()).unwrap();
        assert_eq!(header.channels, 2);
        assert_eq!(header.sample_rate, 5_644_800);
        assert_eq!(header.bits_per_sample, 1);
        assert_eq!(header.sample_count, 40_000);
        assert_eq!(header.block_size, 4096);
        assert_eq!(header.data_size, 2 * 2 * 4096);
        assert_eq!(header.metadata_offset as usize, file.len() - 10);
        assert_eq!(header.payload_bytes_per_channel(), 5000);
        assert!((header.duration_secs() - 40_000.0 / 5_644_800.0).abs() < 1e-12);
    }

    #[test]
    fn rejects_non_dsf() {
        assert!(matches!(
            read_header(&mut [0u8; 92].as_slice()),
            Err(Error::Invalid {
                format: Format::Dsf,
                ..
            })
        ));
        assert!(matches!(
            read_header(&mut b"DSD ".as_slice()),
            Err(Error::Io(_))
        ));
    }

    #[test]
    fn rejects_a_block_size_beyond_the_limit() {
        let data = vec![vec![0xAAu8; 5000], vec![0x55u8; 5000]];
        let mut file = build_dsf(5_644_800, &data, None);
        // `fmt ` starts at byte 28; its block size field at 44 within it.
        let field = DSD_CHUNK_SIZE as usize + 44;
        file[field..field + 4].copy_from_slice(&MAX_BLOCK_SIZE.to_le_bytes());
        assert_eq!(
            read_header(&mut file.as_slice()).unwrap().block_size,
            MAX_BLOCK_SIZE
        );
        file[field..field + 4].copy_from_slice(&(MAX_BLOCK_SIZE + 1).to_le_bytes());
        assert!(read_header(&mut file.as_slice()).is_err());
        file[field..field + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_header(&mut file.as_slice()).is_err());
    }
}
