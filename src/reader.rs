//! [`DsdReader`]: the sound data of a DSF or DSDIFF file, in one layout for both.

use std::io::{self, Read};

use crate::dff::{self, DffHeader, DST_FRAMES_PER_SECOND};
use crate::dsf::{self, DsfHeader};
use crate::{Error, Format};

/// Bytes per channel a plain DSDIFF file is read in (as much as a DSF block).
const DFF_BYTES_PER_CHANNEL: usize = 4096;

/// The header of the file a [`DsdReader`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    /// A DSF file.
    Dsf(DsfHeader),
    /// A DSDIFF file, plain or DST-compressed.
    Dff(DffHeader),
}

/// A piece of a file's sound data, as [`DsdReader::next_sound`] hands it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound<'a> {
    /// Plain DSD: the channels interleaved one byte at a time (a byte of channel 0, one of
    /// channel 1, …), the earliest bit of each byte its most significant. Always a whole
    /// number of bytes per channel.
    Dsd(&'a [u8]),
    /// One DST frame (1/75 s of every channel) of a DST-compressed DSDIFF file, as stored: a
    /// DST decoder turns it into [`Sound::Dsd`]'s layout.
    Dst(&'a [u8]),
}

/// Where a reader stands in the sound data.
#[derive(Debug)]
enum Progress {
    /// DSF: payload bytes per channel still to come.
    Dsf { remaining: u64, lsb_first: bool },
    /// Plain DSDIFF: sound bytes (all channels) still to come.
    Dff { remaining: u64 },
    /// DST DSDIFF: bytes of the `DST ` chunk still to come, and the largest frame accepted.
    Dst { remaining: u64, max_frame: u64 },
}

/// Streams the sound data of a DSF or DSDIFF file from any [`Read`], from the first sample
/// to the last, in pieces of a few kilobytes.
///
/// Plain DSD comes out in DSDIFF's layout whichever the file's format ([`Sound::Dsd`]); a
/// DST-compressed file yields its frames ([`Sound::Dst`]). The reader holds one piece in
/// memory and never reads ahead of it, so it suits a slow or endless source (a network
/// stream) as well as a file.
#[derive(Debug)]
pub struct DsdReader<R> {
    reader: R,
    container: Container,
    progress: Progress,
    /// One DSF block of all channels, as read.
    block: Vec<u8>,
    /// The piece handed out last.
    out: Vec<u8>,
}

impl<R: Read> DsdReader<R> {
    /// Reads the header from `reader`, which stands at the start of the file, and tells DSF
    /// and DSDIFF apart by their first four bytes.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownFormat`] for a file that starts as neither; the errors of
    /// [`dsf::read_header`] and [`dff::read_header`].
    pub fn new(mut reader: R) -> Result<Self, Error> {
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic)?;
        let mut head = magic.as_slice().chain(&mut reader);
        let container = match &magic {
            b"DSD " => Container::Dsf(dsf::read_header(&mut head)?),
            b"FRM8" => Container::Dff(dff::read_header(&mut head)?),
            _ => return Err(Error::UnknownFormat),
        };
        let (progress, block) = match container {
            Container::Dsf(header) => {
                if header.bits_per_sample != 1 && header.bits_per_sample != 8 {
                    return Err(Error::Invalid {
                        format: Format::Dsf,
                        reason: "unsupported bit order",
                    });
                }
                let block = header.block_size as usize * header.channels as usize;
                let progress = Progress::Dsf {
                    remaining: header.payload_bytes_per_channel(),
                    lsb_first: header.bits_per_sample == 1,
                };
                (progress, vec![0; block])
            }
            Container::Dff(header) => match header.dst_frames {
                None => (
                    Progress::Dff {
                        remaining: header.data_size,
                    },
                    Vec::new(),
                ),
                Some(_) => {
                    // A frame stored plainly is one header byte and the frame's DSD bytes; a
                    // coded frame is smaller. Allow twice that before calling it broken.
                    let plain = u64::from(header.sample_rate / DST_FRAMES_PER_SECOND / 8)
                        * u64::from(header.channels);
                    let progress = Progress::Dst {
                        remaining: header.data_size,
                        max_frame: 2 * plain + 64,
                    };
                    (progress, Vec::new())
                }
            },
        };
        Ok(Self {
            reader,
            container,
            progress,
            block,
            out: Vec::new(),
        })
    }

    /// The file's header.
    pub fn container(&self) -> &Container {
        &self.container
    }

    /// Channel count (1 to 6).
    pub fn channels(&self) -> usize {
        match self.container {
            Container::Dsf(header) => header.channels as usize,
            Container::Dff(header) => usize::from(header.channels),
        }
    }

    /// 1-bit sampling rate in Hz (2 822 400 for DSD64).
    pub fn sample_rate(&self) -> u32 {
        match self.container {
            Container::Dsf(header) => header.sample_rate,
            Container::Dff(header) => header.sample_rate,
        }
    }

    /// Samples per channel, as the header states them.
    pub fn sample_count(&self) -> u64 {
        match self.container {
            Container::Dsf(header) => header.sample_count,
            Container::Dff(header) => header.sample_count(),
        }
    }

    /// Whether the sound data is DST-compressed (the pieces are [`Sound::Dst`] frames).
    pub fn is_dst(&self) -> bool {
        matches!(self.container, Container::Dff(header) if header.dst_frames.is_some())
    }

    /// Gives back the underlying reader, standing behind the last piece read.
    pub fn into_inner(self) -> R {
        self.reader
    }

    /// The next piece of sound data, or `None` after the last. A file cut short ends at its
    /// last whole piece (a DSF block, a DSDIFF frame) or byte per channel.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when reading fails; [`Error::Invalid`] for a DST chunk that holds a
    /// frame too large for its rate and channel count.
    pub fn next_sound(&mut self) -> Result<Option<Sound<'_>>, Error> {
        let channels = self.channels();
        match &mut self.progress {
            Progress::Dsf {
                remaining,
                lsb_first,
            } => {
                if *remaining == 0 || !fill(&mut self.reader, &mut self.block)? {
                    *remaining = 0;
                    return Ok(None);
                }
                let block_size = self.block.len() / channels;
                let take = usize::try_from(*remaining).map_or(block_size, |r| r.min(block_size));
                *remaining -= take as u64;
                self.out.resize(take * channels, 0);
                // One channel at a time: a run through its block, a stride through the output.
                for (c, block) in self.block.chunks_exact(block_size).enumerate() {
                    let out = self.out[c..].iter_mut().step_by(channels);
                    if *lsb_first {
                        for (dst, &byte) in out.zip(&block[..take]) {
                            *dst = byte.reverse_bits();
                        }
                    } else {
                        for (dst, &byte) in out.zip(&block[..take]) {
                            *dst = byte;
                        }
                    }
                }
                Ok(Some(Sound::Dsd(&self.out)))
            }
            Progress::Dff { remaining } => {
                let want = (DFF_BYTES_PER_CHANNEL * channels) as u64;
                let len = usize::try_from(want.min(*remaining)).unwrap_or(0);
                self.out.resize(len, 0);
                let got = read_up_to(&mut self.reader, &mut self.out)?;
                let whole = got - got % channels;
                *remaining = if got < len {
                    0
                } else {
                    *remaining - got as u64
                };
                if whole == 0 {
                    *remaining = 0;
                    return Ok(None);
                }
                self.out.truncate(whole);
                Ok(Some(Sound::Dsd(&self.out)))
            }
            Progress::Dst {
                remaining,
                max_frame,
            } => loop {
                if *remaining < 12 {
                    return Ok(None);
                }
                let (id, size) = match dff::chunk(&mut self.reader) {
                    Ok(found) => found,
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                        *remaining = 0;
                        return Ok(None);
                    }
                    Err(error) => return Err(error.into()),
                };
                let padded = size.saturating_add(size % 2);
                *remaining = remaining.saturating_sub(12).saturating_sub(padded);
                if &id == b"DSTF" {
                    if size > *max_frame {
                        return Err(Error::Invalid {
                            format: Format::Dsdiff,
                            reason: "DST frame larger than its rate allows",
                        });
                    }
                    self.out.resize(size as usize, 0);
                    if !fill(&mut self.reader, &mut self.out)? {
                        *remaining = 0;
                        return Ok(None);
                    }
                    if size % 2 == 1 {
                        skip(&mut self.reader, 1)?;
                    }
                    return Ok(Some(Sound::Dst(&self.out)));
                }
                // `DSTC` checksums, `DSTI` indexes and anything else: not sound.
                if !skip(&mut self.reader, padded)? {
                    *remaining = 0;
                    return Ok(None);
                }
            },
        }
    }
}

/// Reads until `buf` is full or the source ends; the bytes read.
fn read_up_to(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut at = 0;
    while at < buf.len() {
        match reader.read(&mut buf[at..]) {
            Ok(0) => break,
            Ok(n) => at += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(at)
}

/// Fills `buf`; `false` when the source ends first.
fn fill(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    Ok(read_up_to(reader, buf)? == buf.len())
}

/// Skips `n` bytes; `false` when the source ends first.
fn skip(reader: &mut impl Read, n: u64) -> io::Result<bool> {
    Ok(io::copy(&mut reader.take(n), &mut io::sink())? == n)
}
