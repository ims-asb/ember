// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Is this file really a silent H.264 video, and nothing else?
//!
//! A declared type proves nothing, so this walks the file's boxes. It accepts
//! what `ember kindle share` makes: one video track, no sound, no text about
//! the place or device, no links to other files, and nothing around the video
//! to hide things in. It does not decode the pictures.

use std::io::{Read, Seek, SeekFrom};

/// The index takes about 20 bytes a frame, so this is over an hour of video.
const MAX_MOOV: u64 = 2 << 20;
/// Padding, and bytes in the video part that no frame uses.
const MAX_SPARE: u64 = 64 << 10;

/// What the page says about a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Video {
    pub secs: u32,
    pub width: u16,
    pub height: u16,
}

type Kind = [u8; 4];

const NOT_MP4: &str = "this isn't an MP4 video";
const CUT: &str = "the video file is cut short or damaged";
const EXTRA: &str = "the video file holds something besides the video";

fn be32(b: &[u8], at: usize) -> Result<u32, &'static str> {
    let s = b.get(at..at + 4).ok_or(CUT)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be16(b: &[u8], at: usize) -> Result<u16, &'static str> {
    let s = b.get(at..at + 2).ok_or(CUT)?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

/// The boxes inside `b`, which they must fill exactly.
fn boxes(mut b: &[u8]) -> Result<Vec<(Kind, &[u8])>, &'static str> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let size = be32(b, 0)? as usize;
        let kind = b.get(4..8).ok_or(CUT)?;
        let body = b.get(8..size).ok_or(CUT)?;
        out.push(([kind[0], kind[1], kind[2], kind[3]], body));
        b = &b[size..];
    }
    Ok(out)
}

/// The boxes in `b`, each kind at most once and only the kinds in `allowed`.
fn only<'a>(b: &'a [u8], allowed: &[&Kind]) -> Result<Vec<(Kind, &'a [u8])>, &'static str> {
    let found = boxes(b)?;
    for (i, (kind, _)) in found.iter().enumerate() {
        if !allowed.contains(&kind) || found[..i].iter().any(|(k, _)| k == kind) {
            return Err(EXTRA);
        }
    }
    Ok(found)
}

fn one<'a>(list: &[(Kind, &'a [u8])], kind: &Kind) -> Result<&'a [u8], &'static str> {
    list.iter()
        .find(|(k, _)| k == kind)
        .map(|(_, b)| *b)
        .ok_or(CUT)
}

/// Check the whole file. `len` is how many bytes it has.
pub fn check(f: &mut (impl Read + Seek), len: u64) -> Result<Video, &'static str> {
    let mut at = 0u64;
    let mut moov: Option<Vec<u8>> = None;
    let (mut media, mut spare) = (0u64, 0u64);
    while at < len {
        let mut head = [0u8; 16];
        let need = if len - at >= 16 { 16 } else { 8 };
        f.seek(SeekFrom::Start(at)).map_err(|_| CUT)?;
        f.read_exact(&mut head[..need])
            .map_err(|_| if at == 0 { NOT_MP4 } else { CUT })?;
        let kind: Kind = [head[4], head[5], head[6], head[7]];
        if at == 0 && &kind != b"ftyp" {
            return Err(NOT_MP4);
        }
        // A size of 1 means the real size follows as 64 bits.
        let (size, header) = match be32(&head, 0)? {
            1 if need == 16 => (
                (u64::from(be32(&head, 8)?) << 32) | u64::from(be32(&head, 12)?),
                16,
            ),
            n => (u64::from(n), 8),
        };
        if size < header || size > len - at {
            return Err(CUT);
        }
        let body = size - header;
        match &kind {
            b"ftyp" if at == 0 && body <= 256 => {}
            b"moov" if moov.is_none() && body <= MAX_MOOV => {
                let mut b = vec![0u8; body as usize];
                f.seek(SeekFrom::Start(at + header)).map_err(|_| CUT)?;
                f.read_exact(&mut b).map_err(|_| CUT)?;
                moov = Some(b);
            }
            b"mdat" => media += body,
            b"free" | b"skip" => spare += body,
            _ => return Err(EXTRA),
        }
        at += size;
    }
    let moov = moov.ok_or(CUT)?;
    let (video, used) = movie(&moov)?;
    if used > media {
        return Err(CUT);
    }
    if spare + (media - used) > MAX_SPARE {
        return Err(EXTRA);
    }
    Ok(video)
}

/// The index: what the video is, and how many bytes its frames take.
fn movie(moov: &[u8]) -> Result<(Video, u64), &'static str> {
    let parts = boxes(moov)?;
    let tracks = parts.iter().filter(|(k, _)| k == b"trak").count();
    if tracks > 1 {
        return Err("the video must have one picture track and no sound");
    }
    let parts = only(moov, &[b"mvhd", b"trak", b"udta"])?;
    if let Ok(udta) = one(&parts, b"udta") {
        no_notes(udta)?;
    }
    let trak = only(one(&parts, b"trak")?, &[b"tkhd", b"edts", b"mdia"])?;
    let mdia = only(one(&trak, b"mdia")?, &[b"mdhd", b"hdlr", b"minf"])?;
    if one(&mdia, b"hdlr")?.get(8..12) != Some(b"vide") {
        return Err("the video must have one picture track and no sound");
    }
    let minf = only(one(&mdia, b"minf")?, &[b"vmhd", b"dinf", b"hdlr", b"stbl"])?;
    own_data(one(&minf, b"dinf")?)?;
    let stbl = only(
        one(&minf, b"stbl")?,
        &[
            b"stsd", b"stts", b"stss", b"ctts", b"stsc", b"stsz", b"stco", b"co64", b"sgpd",
            b"sbgp", b"sdtp",
        ],
    )?;
    let (width, height) = picture(one(&stbl, b"stsd")?)?;
    let used = frame_bytes(one(&stbl, b"stsz")?)?;
    let secs = seconds(one(&mdia, b"mdhd")?)?;
    Ok((
        Video {
            secs,
            width,
            height,
        },
        used,
    ))
}

/// ffmpeg always adds an empty list of notes. Phones and cameras fill theirs
/// with the place and device, which nobody means to share.
fn no_notes(udta: &[u8]) -> Result<(), &'static str> {
    const NOTES: &str = "the video carries notes, like where or how it was made";
    for (kind, body) in boxes(udta)? {
        if &kind != b"meta" {
            return Err(NOTES);
        }
        for (kind, body) in boxes(body.get(4..).ok_or(CUT)?)? {
            let empty = body.len() <= 64 && &kind == b"hdlr" || body.is_empty() && &kind == b"ilst";
            if !empty {
                return Err(NOTES);
            }
        }
    }
    Ok(())
}

/// The frames must be in this file: a track may otherwise name a web address
/// that some players then fetch.
fn own_data(dinf: &[u8]) -> Result<(), &'static str> {
    let dref = one(&only(dinf, &[b"dref"])?, b"dref")?;
    let list = boxes(dref.get(8..).ok_or(CUT)?)?;
    let ours = |(kind, body): &(Kind, &[u8])| kind == b"url " && *body == [0, 0, 0, 1];
    if list.len() == 1 && ours(&list[0]) {
        Ok(())
    } else {
        Err("the video points to another file")
    }
}

/// Width and height, from the one H.264 description there must be.
fn picture(stsd: &[u8]) -> Result<(u16, u16), &'static str> {
    let list = boxes(stsd.get(8..).ok_or(CUT)?)?;
    let [(kind, body)] = list[..] else {
        return Err("the video must be H.264");
    };
    if &kind != b"avc1" {
        return Err("the video must be H.264");
    }
    let (w, h) = (be16(body, 24)?, be16(body, 26)?);
    if !(16..=4096).contains(&w) || !(16..=4096).contains(&h) {
        return Err("the video's pictures are an odd size");
    }
    Ok((w, h))
}

/// What all frames add up to.
fn frame_bytes(stsz: &[u8]) -> Result<u64, &'static str> {
    let (each, count) = (be32(stsz, 4)?, be32(stsz, 8)?);
    if count == 0 {
        return Err("the video has no pictures");
    }
    if each != 0 {
        return Ok(u64::from(each) * u64::from(count));
    }
    let table = stsz.get(12..).ok_or(CUT)?;
    if table.len() as u64 != u64::from(count) * 4 {
        return Err(CUT);
    }
    Ok(table
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u64::from(u32::from_be_bytes(*c)))
        .sum())
}

fn seconds(mdhd: &[u8]) -> Result<u32, &'static str> {
    let (scale, length) = match mdhd.first() {
        Some(0) => (be32(mdhd, 12)?, u64::from(be32(mdhd, 16)?)),
        Some(1) => (
            be32(mdhd, 20)?,
            (u64::from(be32(mdhd, 24)?) << 32) | u64::from(be32(mdhd, 28)?),
        ),
        _ => return Err(CUT),
    };
    if scale == 0 {
        return Err(CUT);
    }
    u32::try_from(length.div_ceil(u64::from(scale))).map_err(|_| CUT)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Cursor;

    pub fn atom(kind: &Kind, body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend(kind);
        v.extend(body);
        v
    }

    fn words(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    /// The parts of a test video that tests change.
    pub struct Parts {
        pub handler: Kind,
        pub codec: Kind,
        pub dref: Vec<u8>,
        pub udta: Vec<u8>,
        pub more_tracks: usize,
        pub media: Vec<u8>,
        pub frames: Vec<u32>,
        pub tail: Vec<u8>,
    }

    impl Default for Parts {
        fn default() -> Self {
            Parts {
                handler: *b"vide",
                codec: *b"avc1",
                dref: atom(b"url ", &[0, 0, 0, 1]),
                udta: Vec::new(),
                more_tracks: 0,
                media: vec![7; 300],
                frames: vec![100, 200],
                tail: Vec::new(),
            }
        }
    }

    /// The smallest file with the shape ffmpeg makes.
    pub fn build(p: &Parts) -> Vec<u8> {
        let mut hdlr = vec![0; 8];
        hdlr.extend(p.handler);
        hdlr.extend([0; 13]);
        let mut entry = vec![0u8; 78];
        entry[24..28].copy_from_slice(&[5, 0, 2, 208]); // 1280x720
        let mut stsd = words(&[0, 1]);
        stsd.extend(atom(&p.codec, &entry));
        let mut dref = words(&[0, 1]);
        dref.extend(&p.dref);
        let mut stsz = words(&[0, 0, p.frames.len() as u32]);
        stsz.extend(words(&p.frames));
        let stbl = [atom(b"stsd", &stsd), atom(b"stsz", &stsz)].concat();
        let minf = [atom(b"dinf", &atom(b"dref", &dref)), atom(b"stbl", &stbl)].concat();
        let mdia = [
            atom(b"mdhd", &words(&[0, 0, 0, 24, 61, 0])),
            atom(b"hdlr", &hdlr),
            atom(b"minf", &minf),
        ]
        .concat();
        let trak = atom(b"trak", &atom(b"mdia", &mdia));
        let mut moov = atom(b"mvhd", &[0; 100]);
        for _ in 0..=p.more_tracks {
            moov.extend(&trak);
        }
        moov.extend(&p.udta);
        [
            atom(b"ftyp", b"isom\0\0\x02\0isomavc1mp41"),
            atom(b"moov", &moov),
            atom(b"free", &[]),
            atom(b"mdat", &p.media),
            p.tail.clone(),
        ]
        .concat()
    }

    fn verdict(b: &[u8]) -> Result<Video, &'static str> {
        check(&mut Cursor::new(b), b.len() as u64)
    }

    #[test]
    fn a_plain_video_passes() {
        assert_eq!(
            verdict(&build(&Parts::default())),
            Ok(Video {
                secs: 3,
                width: 1280,
                height: 720
            })
        );
        let meta = [vec![0; 4], atom(b"hdlr", &[0; 25]), atom(b"ilst", &[])].concat();
        let p = Parts {
            udta: atom(b"udta", &atom(b"meta", &meta)),
            ..Parts::default()
        };
        assert!(verdict(&build(&p)).is_ok(), "ffmpeg's empty notes are fine");
    }

    #[test]
    fn other_files_are_refused_whatever_they_are_called() {
        for b in [
            &b""[..],
            b"<!doctype html><script>alert(1)</script>",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            b"PK\x03\x04aaaaaaaaaaaaaaaaaaaa",
            b"\x1aE\xdf\xa3 a webm file, which is a video too",
            b"MZ",
        ] {
            assert!(verdict(b).is_err(), "{b:?}");
        }
    }

    #[test]
    fn a_file_cut_anywhere_is_refused() {
        let whole = build(&Parts::default());
        for n in 0..whole.len() {
            assert!(verdict(&whole[..n]).is_err(), "cut at {n}");
        }
    }

    #[test]
    fn sound_other_codecs_notes_and_links_out_are_refused() {
        let refused = |p: Parts| verdict(&build(&p)).unwrap_err();
        let sound = Parts {
            handler: *b"soun",
            ..Parts::default()
        };
        assert!(refused(sound).contains("no sound"));
        let two = Parts {
            more_tracks: 1,
            ..Parts::default()
        };
        assert!(refused(two).contains("no sound"));
        let codec = Parts {
            codec: *b"hvc1",
            ..Parts::default()
        };
        assert!(refused(codec).contains("H.264"));
        let place = Parts {
            udta: atom(b"udta", &atom(b"\xa9xyz", b"\0\x12\x15\xc7+47.6-122.3/")),
            ..Parts::default()
        };
        assert!(refused(place).contains("notes"));
        let link = Parts {
            dref: atom(b"url ", b"\0\0\0\0https://example.com/x\0"),
            ..Parts::default()
        };
        assert!(refused(link).contains("another file"));
    }

    #[test]
    fn nothing_can_ride_along_with_the_video() {
        let big = MAX_SPARE as usize + 1;
        for p in [
            Parts {
                tail: atom(b"free", &vec![0; big]),
                ..Parts::default()
            },
            Parts {
                media: vec![0; 300 + big],
                ..Parts::default()
            },
            Parts {
                tail: atom(b"uuid", b"anything"),
                ..Parts::default()
            },
        ] {
            assert_eq!(verdict(&build(&p)), Err(EXTRA));
        }
        let p = Parts {
            frames: vec![1000],
            ..Parts::default()
        };
        assert_eq!(verdict(&build(&p)), Err(CUT), "frames the file lacks");
    }

    #[test]
    fn made_up_sizes_do_no_harm() {
        // Change every byte of the index in turn: any answer is fine, a panic isn't.
        let whole = build(&Parts::default());
        for i in 0..whole.len() - 300 {
            for v in [0, 1, 0x7f, 0xff] {
                let mut b = whole.clone();
                b[i] = v;
                let _ = verdict(&b);
            }
        }
    }
}
