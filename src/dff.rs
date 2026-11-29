//! DSDIFF (`.dff`, Philips DSD Interchange File Format 1.5) header.
//!
//! Layout: a `FRM8` container (form type `DSD `) of big-endian chunks, each an ID, a 64-bit
//! size and its data, padded to an even length: `FVER` (version), `PROP` (form type `SND `,
//! with `FS  ` sample rate, `CHNL` channel count, `CMPR` compression), optional `COMT`/`DIIN`,
//! then the sound data: `DSD ` (uncompressed) or `DST ` (DST-compressed: an `FRTE` chunk with
//! the frame count, then one `DSTF` chunk per frame of 1/75 s, optionally each followed by a
//! `DSTC` checksum). An `ID3 ` chunk with an ID3v2 tag often follows the sound data. Samples
//! are byte-interleaved (one byte of channel 0, one of channel 1, …) and MSB first, unlike
//! DSF; a DST frame decodes to that layout (the `dsd-dst` crate).
//!
//! [`read_header`] reads only up to the start of the sound data, so a player streams the file
//! from there; [`find_id3`] looks for the tag behind it (needs a seekable reader).

use std::io::{self, Read, Seek, SeekFrom};

use crate::{Error, Format};

/// Largest number of bytes [`read_header`] reads before the sound data (property and comment
/// chunks are small; a file that names more is refused).
pub const MAX_HEADER_BYTES: u64 = 1024 * 1024;

/// Frames per second of DST-compressed sound data.
pub const DST_FRAMES_PER_SECOND: u32 = 75;

/// Parsed DSDIFF header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DffHeader {
    /// Channel count (1..=6).
    pub channels: u16,
    /// 1-bit sampling frequency in Hz (2822400 = DSD64).
    pub sample_rate: u32,
    /// Offset of the first sample byte in the file (of a DST file: the first chunk after
    /// `FRTE`, usually the first `DSTF`).
    pub data_offset: u64,
    /// Size of the sample data in bytes (all channels; of a DST file: the frame chunks).
    pub data_size: u64,
    /// The frame count of a DST-compressed file (`None`: uncompressed).
    pub dst_frames: Option<u32>,
}

impl DffHeader {
    /// Samples per channel.
    pub fn sample_count(&self) -> u64 {
        match self.dst_frames {
            Some(frames) => u64::from(frames) * u64::from(self.sample_rate / DST_FRAMES_PER_SECOND),
            None => self.data_size / u64::from(self.channels.max(1)) * 8,
        }
    }

    /// Playback duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.sample_count() as f64 / f64::from(self.sample_rate)
        }
    }

    /// Bytes per channel (of a DST file: once decoded).
    pub fn bytes_per_channel(&self) -> u64 {
        self.sample_count() / 8
    }
}

fn invalid(reason: &'static str) -> Error {
    Error::Invalid {
        format: Format::Dsdiff,
        reason,
    }
}

/// Reads a chunk header: its ID and size.
pub(crate) fn chunk(reader: &mut impl Read) -> io::Result<([u8; 4], u64)> {
    let mut head = [0u8; 12];
    reader.read_exact(&mut head)?;
    let id = [head[0], head[1], head[2], head[3]];
    let mut size = [0u8; 8];
    size.copy_from_slice(&head[4..12]);
    Ok((id, u64::from_be_bytes(size)))
}

/// Reads `size` bytes (bounded by `budget`, which it lowers).
fn take(reader: &mut impl Read, size: u64, budget: &mut u64) -> Result<Vec<u8>, Error> {
    if size > *budget {
        return Err(invalid("header chunks too large"));
    }
    *budget -= size;
    let mut data = vec![0u8; usize::try_from(size).map_err(|_| invalid("chunk size"))?];
    reader.read_exact(&mut data)?;
    Ok(data)
}

/// Skips `size` bytes (bounded by `budget`).
fn skip(reader: &mut impl Read, size: u64, budget: &mut u64) -> Result<(), Error> {
    if size > *budget {
        return Err(invalid("header chunks too large"));
    }
    *budget -= size;
    let skipped = io::copy(&mut reader.take(size), &mut io::sink())?;
    if skipped < size {
        return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    Ok(())
}

/// The property chunk's sample rate, channel count and whether the data is uncompressed.
fn properties(prop: &[u8]) -> Result<(u32, u16, bool), Error> {
    if prop.get(0..4) != Some(b"SND ".as_slice()) {
        return Err(invalid("PROP is not SND"));
    }
    let (mut rate, mut channels, mut raw) = (None, None, true);
    let mut at = 4usize;
    while at + 12 <= prop.len() {
        let id = &prop[at..at + 4];
        let mut size = [0u8; 8];
        size.copy_from_slice(&prop[at + 4..at + 12]);
        let size = usize::try_from(u64::from_be_bytes(size)).map_err(|_| invalid("PROP size"))?;
        let body = (at + 12)
            .checked_add(size)
            .and_then(|end| prop.get(at + 12..end))
            .ok_or_else(|| invalid("PROP chunk cut off"))?;
        match id {
            b"FS  " if size >= 4 => {
                rate = Some(u32::from_be_bytes([body[0], body[1], body[2], body[3]]));
            }
            b"CHNL" if size >= 2 => channels = Some(u16::from_be_bytes([body[0], body[1]])),
            b"CMPR" if size >= 4 => raw = &body[0..4] == b"DSD ",
            _ => {}
        }
        at += 12 + size + size % 2;
    }
    match (rate, channels) {
        (Some(rate), Some(channels)) => Ok((rate, channels, raw)),
        _ => Err(invalid("PROP without FS or CHNL")),
    }
}

/// Reads and validates the DSDIFF header up to the first sample byte (of a DST file: up to the
/// first frame chunk); the reader then stands at [`DffHeader::data_offset`].
///
/// # Errors
///
/// [`Error::Invalid`] for anything but a 1-bit DSDIFF file with 1 to 6 channels, uncompressed
/// or DST (a missing property, a DST rate that splits into no whole bytes per frame or a
/// frame rate other than 75, header chunks over [`MAX_HEADER_BYTES`]); [`Error::Io`] when
/// reading fails or the file ends before its sound data.
pub fn read_header(reader: &mut impl Read) -> Result<DffHeader, Error> {
    let (id, _) = chunk(reader)?;
    let mut form = [0u8; 4];
    reader.read_exact(&mut form)?;
    if &id != b"FRM8" || &form != b"DSD " {
        return Err(invalid("missing FRM8/DSD form"));
    }
    let mut offset = 16u64;
    let mut budget = MAX_HEADER_BYTES;
    let mut props = None;
    loop {
        let (id, size) = chunk(reader)?;
        offset += 12;
        match &id {
            b"PROP" => {
                let body = take(reader, size, &mut budget)?;
                props = Some(properties(&body)?);
            }
            b"DSD " | b"DST " => {
                let (sample_rate, channels, raw) =
                    props.ok_or_else(|| invalid("sound data before PROP"))?;
                if !(1..=6).contains(&channels) || sample_rate == 0 {
                    return Err(invalid("unsupported channel count or rate"));
                }
                if raw != (&id == b"DSD ") {
                    return Err(invalid("CMPR does not match the sound data"));
                }
                if raw {
                    return Ok(DffHeader {
                        channels,
                        sample_rate,
                        data_offset: offset,
                        data_size: size - size % u64::from(channels),
                        dst_frames: None,
                    });
                }
                if !sample_rate.is_multiple_of(DST_FRAMES_PER_SECOND * 8) {
                    return Err(invalid("DST rate without whole bytes per frame"));
                }
                let (frte, frte_size) = chunk(reader)?;
                if &frte != b"FRTE" || frte_size != 6 || size < 18 {
                    return Err(invalid("DST without FRTE"));
                }
                let mut info = [0u8; 6];
                reader.read_exact(&mut info)?;
                let frames = u32::from_be_bytes([info[0], info[1], info[2], info[3]]);
                if u32::from(u16::from_be_bytes([info[4], info[5]])) != DST_FRAMES_PER_SECOND {
                    return Err(invalid("DST frame rate other than 75"));
                }
                return Ok(DffHeader {
                    channels,
                    sample_rate,
                    data_offset: offset + 18,
                    data_size: size - 18,
                    dst_frames: Some(frames),
                });
            }
            _ => skip(reader, size, &mut budget)?,
        }
        if size % 2 == 1 {
            skip(reader, 1, &mut budget)?;
        }
        offset += size + size % 2;
    }
}

/// The ID3v2 tag of a DSDIFF file: the bytes of an `ID3 ` chunk behind the sound data (or
/// before it), at most `max` bytes; `None` when there is none. Seeks through the top-level
/// chunks, never reads the sound data.
///
/// # Errors
///
/// [`Error::Io`] when reading or seeking fails; [`Error::Invalid`] for a file that is no
/// DSDIFF.
pub fn find_id3<R: Read + Seek>(reader: &mut R, max: u64) -> Result<Option<Vec<u8>>, Error> {
    reader.seek(SeekFrom::Start(0))?;
    let (id, form_size) = chunk(reader)?;
    let mut form = [0u8; 4];
    reader.read_exact(&mut form)?;
    if &id != b"FRM8" || &form != b"DSD " {
        return Err(invalid("missing FRM8/DSD form"));
    }
    let end = form_size.saturating_add(12);
    let mut at = 16u64;
    while at.saturating_add(12) <= end {
        reader.seek(SeekFrom::Start(at))?;
        let (id, size) = match chunk(reader) {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if &id == b"ID3 " {
            let mut tag = Vec::new();
            reader.take(size.min(max)).read_to_end(&mut tag)?;
            return Ok(Some(tag));
        }
        at = at
            .saturating_add(12)
            .saturating_add(size)
            .saturating_add(size % 2);
    }
    Ok(None)
}

/// Builds a DSDIFF file in memory (tests and fixtures). `channel_data[c]` are MSB-first bytes
/// of equal length; `id3` is put in an `ID3 ` chunk behind the sound data.
///
/// Only with the feature `write`.
#[cfg(any(test, feature = "write"))]
pub fn build_dff(sample_rate: u32, channel_data: &[Vec<u8>], id3: Option<&[u8]>) -> Vec<u8> {
    let channels = channel_data.len();
    let per_channel = channel_data.first().map_or(0, Vec::len);
    let mut data = Vec::with_capacity(per_channel * channels);
    for i in 0..per_channel {
        for channel in channel_data {
            data.push(channel[i]);
        }
    }
    build(sample_rate, channels, b"DSD ", &data, id3)
}

/// Builds a DST-compressed DSDIFF file in memory (tests and fixtures): `frames` are the
/// bodies of its `DSTF` chunks, each followed by a `DSTC` chunk (a checksum readers skip).
///
/// Only with the feature `write`.
#[cfg(any(test, feature = "write"))]
pub fn build_dst_dff(
    sample_rate: u32,
    channels: usize,
    frames: &[Vec<u8>],
    id3: Option<&[u8]>,
) -> Vec<u8> {
    let mut data = Vec::new();
    put_chunk(&mut data, b"FRTE", &{
        let mut frte = (frames.len() as u32).to_be_bytes().to_vec();
        frte.extend_from_slice(&(DST_FRAMES_PER_SECOND as u16).to_be_bytes());
        frte
    });
    for frame in frames {
        put_chunk(&mut data, b"DSTF", frame);
        put_chunk(&mut data, b"DSTC", &[0; 4]);
    }
    build(sample_rate, channels, b"DST ", &data, id3)
}

#[cfg(any(test, feature = "write"))]
fn put_chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(body.len() as u64).to_be_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
}

/// A DSDIFF file whose sound chunk is `sound` (`DSD ` or `DST `) with body `data`.
#[cfg(any(test, feature = "write"))]
fn build(
    sample_rate: u32,
    channels: usize,
    sound: &[u8; 4],
    data: &[u8],
    id3: Option<&[u8]>,
) -> Vec<u8> {
    let put = put_chunk;
    let mut prop = b"SND ".to_vec();
    put(&mut prop, b"FS  ", &sample_rate.to_be_bytes());
    let mut chnl = (channels as u16).to_be_bytes().to_vec();
    for c in 0..channels {
        chnl.extend_from_slice(match c {
            0 => b"SLFT",
            1 => b"SRGT",
            _ => b"C000",
        });
    }
    put(&mut prop, b"CHNL", &chnl);
    let mut cmpr = sound.to_vec();
    let name: &[u8] = if sound == b"DSD " {
        b"not compressed"
    } else {
        b"DST Encoded"
    };
    cmpr.push(name.len() as u8);
    cmpr.extend_from_slice(name);
    put(&mut prop, b"CMPR", &cmpr);
    let mut body = b"DSD ".to_vec();
    put(&mut body, b"FVER", &0x0105_0000u32.to_be_bytes());
    put(&mut body, b"PROP", &prop);
    put(&mut body, sound, data);
    if let Some(tag) = id3 {
        put(&mut body, b"ID3 ", tag);
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&(body.len() as u64).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let data = vec![vec![0xAAu8; 5001], vec![0x55u8; 5001]];
        let file = build_dff(5_644_800, &data, Some(b"ID3\x03\x00\x00\x00\x00\x00\x00"));
        let mut reader = file.as_slice();
        let header = read_header(&mut reader).unwrap();
        assert_eq!(header.channels, 2);
        assert_eq!(header.sample_rate, 5_644_800);
        assert_eq!(header.data_size, 10_002);
        assert_eq!(header.bytes_per_channel(), 5001);
        assert_eq!(header.sample_count(), 40_008);
        // The reader stands at the first sample byte: channel 0, then channel 1.
        assert_eq!(&reader[..2], &[0xAA, 0x55]);
        assert_eq!(file.len() - reader.len(), header.data_offset as usize);
        let tag = find_id3(&mut io::Cursor::new(&file), 1024)
            .unwrap()
            .unwrap();
        assert_eq!(&tag[..3], b"ID3");
        let plain = build_dff(2_822_400, &data, None);
        assert_eq!(find_id3(&mut io::Cursor::new(&plain), 1024).unwrap(), None);
    }

    #[test]
    fn dst_header() {
        let frames = vec![vec![0x00, 0x11, 0x22], vec![0x00; 4]];
        let file = build_dst_dff(2_822_400, 2, &frames, Some(b"ID3\x03\0\0\0\0\0\0"));
        let mut reader = file.as_slice();
        let header = read_header(&mut reader).unwrap();
        assert_eq!(header.dst_frames, Some(2));
        assert_eq!(header.sample_count(), 2 * 37_632);
        assert_eq!(header.bytes_per_channel(), 2 * 4704);
        assert!((header.duration_secs() - 2.0 / 75.0).abs() < 1e-9);
        // The reader stands at the first frame chunk.
        assert_eq!(&reader[..4], b"DSTF");
        assert_eq!(file.len() - reader.len(), header.data_offset as usize);
        assert!(find_id3(&mut io::Cursor::new(&file), 1024)
            .unwrap()
            .is_some());
        // DST needs whole bytes per frame and an FRTE chunk first.
        let odd = build_dst_dff(2_822_401, 2, &frames, None);
        assert!(read_header(&mut odd.as_slice()).is_err());
        let mut no_frte = file.clone();
        let at = no_frte.windows(4).position(|w| w == b"FRTE").unwrap();
        no_frte[at..at + 4].copy_from_slice(b"XXXX");
        assert!(read_header(&mut no_frte.as_slice()).is_err());
    }

    #[test]
    fn rejects_a_mismatched_compression_and_other_files() {
        let data = vec![vec![0u8; 8], vec![0u8; 8]];
        let mut file = build_dff(2_822_400, &data, None);
        let cmpr = file.windows(4).position(|w| w == b"CMPR").unwrap() + 12;
        file[cmpr..cmpr + 4].copy_from_slice(b"DST ");
        assert!(read_header(&mut file.as_slice()).is_err());
        assert!(read_header(&mut [0u8; 64].as_slice()).is_err());
        assert!(read_header(&mut b"FRM8".as_slice()).is_err());
        let dsf = crate::dsf::build_dsf(2_822_400, &data, None);
        assert!(read_header(&mut dsf.as_slice()).is_err());
    }

    #[test]
    fn refuses_huge_header_chunks() {
        let mut file = b"FRM8\0\0\0\0\0\0\0\0DSD COMT".to_vec();
        file.extend_from_slice(&u64::MAX.to_be_bytes());
        assert!(read_header(&mut file.as_slice()).is_err());
    }

    #[test]
    fn refuses_a_property_size_past_the_end_of_memory() {
        let mut prop = b"SND FS  ".to_vec();
        prop.extend_from_slice(&u64::MAX.to_be_bytes());
        let mut file = b"FRM8\0\0\0\0\0\0\0\0DSD PROP".to_vec();
        file.extend_from_slice(&(prop.len() as u64).to_be_bytes());
        file.extend_from_slice(&prop);
        let error = read_header(&mut file.as_slice()).unwrap_err();
        assert!(matches!(error, Error::Invalid { .. }), "{error}");
    }
}
