# dsd-file

`dsd-file` reads the two file formats 1-bit DSD audio comes in: DSF (`.dsf`) and DSDIFF
(`.dff`), plain or DST-compressed. Whatever the format, the sound data comes out in one
layout: the channels interleaved one byte at a time, the earliest bit of each byte its most
significant.

```rust,no_run
use dsd_file::{DsdReader, Sound};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufReader::new(std::fs::File::open("album.dsf")?);
    let mut reader = DsdReader::new(file)?;
    println!("{} channels at {} Hz", reader.channels(), reader.sample_rate());
    while let Some(sound) = reader.next_sound()? {
        match sound {
            Sound::Dsd(_bytes) => { /* to a DoP packer, a DSD-to-PCM converter, a DAC */ }
            Sound::Dst(_frame) => { /* to a DST decoder, such as the dsd-dst crate */ }
        }
    }
    Ok(())
}
```

## What it does

| | |
|---|---|
| Formats | DSF (format id 0, either bit order) and DSDIFF 1.5 (`DSD ` or `DST ` sound data) |
| Channels | 1 to 6 |
| Rates | any (DSD64 to DSD1024, 44.1 kHz and 48 kHz families); DST needs whole bytes per frame |
| Output | plain DSD interleaved by channel, MSB first (DSDIFF's layout), in pieces of 4096 bytes per channel; DST frames as stored, one per 1/75 s |
| Headers | rate, channels, length and the place of the ID3v2 tag, without reading the sound data (`dsf::read_header`, `dff::read_header`, `dff::find_id3`) |
| Sources | any `Read`: it never seeks and never reads ahead of the piece it hands out |
| Writers | DSF and DSDIFF files in memory for tests (feature `write`) |

A file cut short ends at its last whole piece instead of failing, as a player wants. Sizes
in a header are checked before anything is allocated: a DSF block over 64 KiB, header chunks
over 1 MiB or a DST frame larger than its rate allows are refused, so a damaged or hostile
file cannot make the reader allocate gigabytes.

## What it does not do

- **Decode DST.** The frames come out compressed; [`dsd-dst`](https://github.com/otoya-studio/dsd-dst)
  decodes them into the same layout.
- **Convert to PCM.** [`dsd-pcm`](https://github.com/otoya-studio/dsd-pcm) does that, and packs
  DoP.
- **Seek.** A reader starts at the first sample; with a seekable file, a DSF block, a DSDIFF
  byte offset or a DST frame is a fixed number of samples to seek to.
- **Parse tags.** The ID3v2 tag is located, not read.
- **DSDIFF edit masters** (`DIIN` markers, `MANF`) and DSF's multi-bit formats.

## Together

`dsd-file`, `dsd-dst` and `dsd-pcm` make a DSD chain in pure Rust without `unsafe`: read a
file, decode DST, convert to PCM or pack DoP for a DAC. Each works without the others.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in this crate by you, as defined in the
Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
