//! Reading of the two file formats 1-bit DSD audio comes in: DSF (`.dsf`, Sony's DSD Stream
//! File) and DSDIFF (`.dff`, Philips' DSD Interchange File Format), its sound data plain or
//! DST-compressed.
//!
//! The two formats store the same bits in different orders. DSF keeps each channel in blocks
//! of its own (4096 bytes per channel, one after the other) and the earliest bit of each byte
//! its least significant; DSDIFF interleaves the channels one byte at a time, the earliest
//! bit of each byte its most significant. A [`DsdReader`] hands both out in the DSDIFF
//! layout, so the code behind it (a DoP packer, a DSD-to-PCM converter, a DAC driver) has one
//! layout to handle. A DST-compressed DSDIFF file yields its frames as they are, for a DST
//! decoder (the `dsd-dst` crate) to turn into the same layout.
//!
//! The headers alone are in [`dsf`] and [`dff`], for a scanner that only wants a file's rate,
//! channel count and length, or its ID3v2 tag.
//!
//! # Example
//!
//! ```
//! use dsd_file::{DsdReader, Sound};
//!
//! # let left = vec![0b1001_0110u8; 4096];
//! # let right = vec![0b0110_1001u8; 4096];
//! # let file = dsd_file::dsf::build_dsf(2_822_400, &[left, right], None);
//! // `file` holds a DSF file (any `Read` does: a `File`, a `BufReader`, a socket).
//! let mut reader = DsdReader::new(file.as_slice())?;
//! assert_eq!(reader.channels(), 2);
//! assert_eq!(reader.sample_rate(), 2_822_400);
//! while let Some(sound) = reader.next_sound()? {
//!     match sound {
//!         // Left byte, right byte, left byte, …; the earliest bit of each the highest.
//!         Sound::Dsd(bytes) => assert_eq!(&bytes[..2], &[0b0110_1001, 0b1001_0110]),
//!         // Only a DST-compressed DSDIFF file yields frames: one per 1/75 s.
//!         Sound::Dst(_frame) => unreachable!(),
//!     }
//! }
//! # Ok::<(), dsd_file::Error>(())
//! ```
//!
//! # What it does not do
//!
//! - **Decoding DST.** Frames come out compressed; `dsd-dst` decodes them.
//! - **Seeking.** A reader starts at the first sample. Both formats make seeking easy for a
//!   caller with a seekable file: a DSF block or a DSDIFF byte offset is a fixed number of
//!   samples, a DST frame 1/75 s.
//! - **Tags.** [`dff::find_id3`] and [`dsf::DsfHeader::metadata_offset`] locate the ID3v2
//!   tag; parsing it is an ID3 library's job.
//! - **Multi-bit DSD, DSF's other format ids, the DSDIFF edit master chunks** (`DIIN`
//!   markers): refused or skipped.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod dff;
pub mod dsf;
mod reader;

use std::{fmt, io};

pub use reader::{Container, DsdReader, Sound};

/// The file formats this crate reads, for naming them in errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// DSF, Sony's DSD Stream File (`.dsf`).
    Dsf,
    /// DSDIFF, Philips' DSD Interchange File Format (`.dff`).
    Dsdiff,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dsf => "DSF",
            Self::Dsdiff => "DSDIFF",
        })
    }
}

/// Why a file could not be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Reading failed, or the file ended inside its header.
    Io(io::Error),
    /// The file is not of a format this crate reads (neither DSF nor DSDIFF).
    UnknownFormat,
    /// The file breaks its format, or uses a part of it this crate does not read (multi-bit
    /// DSD, more than 6 channels, a block size or header over the limits).
    Invalid {
        /// The format the file claimed to be.
        format: Format,
        /// What is wrong with it.
        reason: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::UnknownFormat => f.write_str("not a DSF or DSDIFF file"),
            Self::Invalid { format, reason } => write!(f, "invalid {format}: {reason}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// For callers whose own errors are `io::Error`: a broken or unknown file becomes
/// [`io::ErrorKind::InvalidData`] with the same message.
impl From<Error> for io::Error {
    fn from(error: Error) -> Self {
        match error {
            Error::Io(error) => error,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        }
    }
}

/// DSD silence (`01101001`), the byte a DSF file pads its last block with.
pub const DSD_SILENCE: u8 = 0x69;
/// The most channels either format may carry.
pub const MAX_CHANNELS: usize = 6;

// The README's examples run as doctests, so they stay correct.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
