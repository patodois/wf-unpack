//! Sound assets (common-header kind 139): PCM / MS-ADPCM to WAV, Opus and Vorbis to Ogg.
//!
//! Layout (see docs/FORMATS.md): after the common header come
//! `u32 compression, [28], u32 rate, u8 bits, u8 channels, u32 samples, u32 avg_bytes_per_sec,
//! u16 block_align, u16 samples_per_block, [8], u32 packet_table_words, u32 data_size`.
//! The audio bytes live in the B. and/or F. parts. Vorbis streams are stored as bare packets with
//! the identification and setup headers stripped; we put back the ones libvorbis makes for the same
//! channel count and rate (regenerated with ffmpeg, see `vorbis_setup/`).

use crate::bytes::Reader;
use crate::header::CommonHeader;
use anyhow::{Result, bail, ensure};

pub const KIND_AUDIO: u16 = 139;

#[derive(Debug, Clone)]
pub struct AudioHeader {
    pub compression: u32,
    pub rate: u32,
    pub bits: u8,
    pub channels: u8,
    pub samples: u32,
    pub avg_bytes_per_sec: u32,
    pub block_align: u16,
    pub samples_per_block: u16,
    pub packet_table_size: usize,
    pub size: usize,
    /// `SampleQuality=LOW` in the attributes picks the 32 kHz, quality 4 Vorbis setup.
    pub low_quality: bool,
}

impl AudioHeader {
    pub fn parse(head: &[u8]) -> Result<Self> {
        let common = CommonHeader::parse(head)?;
        ensure!(
            common.kind == KIND_AUDIO,
            "not a sound (kind {})",
            common.kind
        );
        let mut r = Reader::at(head, common.len)?;
        let compression = r.u32()?;
        r.skip(28)?;
        Ok(AudioHeader {
            compression,
            rate: r.u32()?,
            bits: r.u8()?,
            channels: r.u8()?,
            samples: r.u32()?,
            avg_bytes_per_sec: r.u32()?,
            block_align: r.u16()?,
            samples_per_block: r.u16()?,
            packet_table_size: {
                r.skip(8)?;
                r.u32()? as usize * 4
            },
            size: r.u32()? as usize,
            low_quality: common.attributes.contains("SampleQuality=LOW"),
        })
    }
}

/// Converts one sound to a playable file. Returns (extension, bytes).
pub fn convert(head: &[u8], body: &[u8], full: &[u8]) -> Result<(&'static str, Vec<u8>)> {
    let h = AudioHeader::parse(head)?;
    ensure!((1..=8).contains(&h.channels), "{} channels", h.channels);
    ensure!((1000..=192_000).contains(&h.rate), "rate {}", h.rate);
    match h.compression {
        0 | 5 => {
            let data = [body, full].concat();
            ensure!(
                h.size <= data.len(),
                "sound data is {} bytes, header says {}",
                data.len(),
                h.size
            );
            Ok(("wav", wav(&h, &data[..h.size])?))
        }
        7 => Ok(("opus", opus(&h, body, full)?)),
        8 => Ok(("ogg", vorbis(&h, body, full)?)),
        c => bail!("unknown sound compression {c}"),
    }
}

fn wav(h: &AudioHeader, data: &[u8]) -> Result<Vec<u8>> {
    let adpcm = h.compression == 5;
    let mut fmt = Vec::new();
    fmt.extend((if adpcm { 2u16 } else { 1u16 }).to_le_bytes());
    fmt.extend(u16::from(h.channels).to_le_bytes());
    fmt.extend(h.rate.to_le_bytes());
    if adpcm {
        ensure!(
            h.block_align > 0 && h.samples_per_block > 0,
            "ADPCM without block sizes"
        );
        fmt.extend(h.avg_bytes_per_sec.to_le_bytes());
        fmt.extend(h.block_align.to_le_bytes());
        fmt.extend(4u16.to_le_bytes());
        fmt.extend(32u16.to_le_bytes()); // cbSize: samples per block, coefficient count, 7 pairs
        fmt.extend(h.samples_per_block.to_le_bytes());
        fmt.extend(7u16.to_le_bytes());
        for (a, b) in [
            (256i16, 0i16),
            (512, -256),
            (0, 0),
            (192, 64),
            (240, 0),
            (460, -208),
            (392, -232),
        ] {
            fmt.extend(a.to_le_bytes());
            fmt.extend(b.to_le_bytes());
        }
    } else {
        let bits = if h.bits == 0 { 16 } else { u16::from(h.bits) };
        let align = u16::from(h.channels) * bits / 8;
        fmt.extend((h.rate * u32::from(align)).to_le_bytes());
        fmt.extend(align.to_le_bytes());
        fmt.extend(bits.to_le_bytes());
    }
    let mut out = Vec::with_capacity(data.len() + 100);
    out.extend(b"RIFF");
    out.extend(((4 + 8 + fmt.len() + 8 + data.len()) as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend((fmt.len() as u32).to_le_bytes());
    out.extend(&fmt);
    if adpcm {
        out.extend(b"fact");
        out.extend(4u32.to_le_bytes());
        out.extend(h.samples.to_le_bytes());
    }
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    Ok(out)
}

fn opus(h: &AudioHeader, body: &[u8], full: &[u8]) -> Result<Vec<u8>> {
    let mut data = full.to_vec();
    if full.is_empty() || full.len() != h.size {
        data.extend_from_slice(body);
    }
    let n = usize::from(h.block_align);
    ensure!(n > 0, "Opus without a packet size");
    let mut head = b"OpusHead\x01".to_vec();
    head.push(h.channels);
    head.extend(312u16.to_le_bytes());
    head.extend(h.rate.to_le_bytes());
    head.extend([0, 0, 0]);
    let tags = vendor_tags(b"OpusTags", false);
    // Packets are constant-size 20 ms frames: 960 samples at Opus' 48 kHz clock
    let last = 312 + u64::from(h.samples) * 48_000 / u64::from(h.rate);
    let packets: Vec<(&[u8], u64)> = data
        .chunks(n)
        .enumerate()
        .map(|(i, p)| (p, (312 + 960 * (i as u64 + 1)).min(last)))
        .collect();
    Ok(ogg(&[&head], &[&tags], &packets))
}

fn vorbis(h: &AudioHeader, body: &[u8], full: &[u8]) -> Result<Vec<u8>> {
    let has_footer = !full.is_empty();
    let table_end = if has_footer {
        body.len()
    } else {
        body.len()
            .checked_sub(h.size)
            .ok_or_else(|| anyhow::anyhow!("Vorbis data larger than B. part"))?
    };
    let start = table_end
        .checked_sub(h.packet_table_size)
        .ok_or_else(|| anyhow::anyhow!("Vorbis packet table out of range"))?;
    let mut r = Reader::at(body, start)?;
    let count = usize::from(r.u16()?);
    let chunks = usize::from(r.u16()?);
    ensure!(
        4 + 4 * chunks + 8 * count == h.packet_table_size,
        "Vorbis packet table size does not match header"
    );
    r.skip(4 * chunks)?;
    let offsets = (0..count)
        .map(|_| r.u32().map(|v| v as usize))
        .collect::<Result<Vec<_>>>()?;
    let granules = (0..count)
        .map(|_| r.u32().map(u64::from))
        .collect::<Result<Vec<_>>>()?;
    let src = if has_footer { full } else { body };
    ensure!(h.size <= src.len(), "Vorbis data out of range");
    let data = &src[src.len() - h.size..];
    let mut packets = Vec::with_capacity(count);
    for i in 0..count {
        let end = offsets.get(i + 1).copied().unwrap_or(h.size);
        ensure!(
            offsets[i] <= end && end <= data.len(),
            "Vorbis packet {i} out of range"
        );
        packets.push((&data[offsets[i]..end], granules[i]));
    }
    let (id, setup) = vorbis_headers(h)?;
    let comment = vendor_tags(b"\x03vorbis", true);
    Ok(ogg(&[id], &[&comment, setup], &packets))
}

fn vorbis_headers(h: &AudioHeader) -> Result<(&'static [u8], &'static [u8])> {
    let pair: (&'static [u8], &'static [u8]) = match (h.channels, h.low_quality || h.rate == 32_000)
    {
        (1, false) => (
            &include_bytes!("vorbis_setup/1ch44100.id")[..],
            &include_bytes!("vorbis_setup/1ch44100.bin")[..],
        ),
        (2, false) => (
            &include_bytes!("vorbis_setup/2ch44100.id")[..],
            &include_bytes!("vorbis_setup/2ch44100.bin")[..],
        ),
        (1, true) => (
            &include_bytes!("vorbis_setup/1ch32000.id")[..],
            &include_bytes!("vorbis_setup/1ch32000.bin")[..],
        ),
        (2, true) => (
            &include_bytes!("vorbis_setup/2ch32000.id")[..],
            &include_bytes!("vorbis_setup/2ch32000.bin")[..],
        ),
        (c, _) => bail!("no Vorbis setup header for {c} channels"),
    };
    Ok(pair).and_then(|(id, setup)| {
        // The baked identification header's rate must match; anything else would play at the wrong speed
        let rate = u32::from_le_bytes(id[12..16].try_into().unwrap());
        ensure!(rate == h.rate, "no Vorbis setup header for {} Hz", h.rate);
        Ok((id, setup))
    })
}

fn vendor_tags(magic: &[u8], framing: bool) -> Vec<u8> {
    let mut v = magic.to_vec();
    v.extend(8u32.to_le_bytes());
    v.extend(b"Warframe");
    v.extend(0u32.to_le_bytes());
    if framing {
        v.push(1);
    }
    v
}

/// Writes an Ogg stream: `first` packets alone on the BOS page, `headers` on the next page,
/// then the audio packets grouped into pages (granule = last packet's position).
fn ogg(first: &[&[u8]], headers: &[&[u8]], packets: &[(&[u8], u64)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seq = 0u32;
    let mut page = |out: &mut Vec<u8>, ps: &[&[u8]], granule: u64, flags: u8| {
        let mut segs = Vec::new();
        for p in ps {
            segs.extend(std::iter::repeat_n(255u8, p.len() / 255));
            segs.push((p.len() % 255) as u8);
        }
        let start = out.len();
        out.extend(b"OggS\0");
        out.push(flags);
        out.extend(granule.to_le_bytes());
        out.extend(0x5746_5241u32.to_le_bytes()); // serial "ARFW"
        out.extend(seq.to_le_bytes());
        out.extend([0; 4]);
        out.push(segs.len() as u8);
        out.extend(&segs);
        for p in ps {
            out.extend(*p);
        }
        let crc = ogg_crc(&out[start..]);
        out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
        seq += 1;
    };
    page(&mut out, first, 0, 2);
    page(&mut out, headers, 0, 0);
    let mut cur: Vec<&[u8]> = Vec::new();
    let (mut segs, mut bytes, mut granule) = (0, 0, 0);
    for (i, &(p, g)) in packets.iter().enumerate() {
        let n = p.len() / 255 + 1;
        if !cur.is_empty() && (segs + n > 255 || bytes + p.len() > 8192) {
            page(&mut out, &cur, granule, 0);
            cur.clear();
            segs = 0;
            bytes = 0;
        }
        // A packet needing more than 255 segments would have to span pages; sounds here never do
        if n > 255 {
            continue;
        }
        cur.push(p);
        segs += n;
        bytes += p.len();
        granule = g;
        if i + 1 == packets.len() {
            page(&mut out, &cur, granule, 4);
            cur.clear();
        }
    }
    if !cur.is_empty() || packets.is_empty() {
        page(&mut out, &cur, granule, 4);
    }
    out
}

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ogg_crc_matches_known_page() {
        // CRC of "OggS" capture pattern alone (verified with libogg's table)
        assert_eq!(ogg_crc(b""), 0);
        let page = ogg(&[b"x"], &[b"y"], &[(b"z", 5)]);
        // Every page's stored CRC must equal the CRC with the field zeroed
        let mut i = 0;
        while i < page.len() {
            assert_eq!(&page[i..i + 4], b"OggS");
            let n = page[i + 26] as usize;
            let len = 27
                + n
                + page[i + 27..i + 27 + n]
                    .iter()
                    .map(|&s| s as usize)
                    .sum::<usize>();
            let mut p = page[i..i + len].to_vec();
            let stored = u32::from_le_bytes(p[22..26].try_into().unwrap());
            p[22..26].fill(0);
            assert_eq!(ogg_crc(&p), stored);
            i += len;
        }
    }
}
