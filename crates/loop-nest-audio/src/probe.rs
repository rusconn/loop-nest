use std::{
    borrow::Cow,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use symphonia::core::{
    audio::Channels,
    codecs::audio::{
        AudioCodecId, AudioCodecParameters,
        well_known::{CODEC_ID_AAC, CODEC_ID_FLAC, CODEC_ID_VORBIS},
    },
    formats::{FormatOptions, FormatReader, probe::Hint},
    io::{MediaSourceStream, MediaSourceStreamOptions},
    meta::{MetadataOptions, RawValue, StandardTag},
};
use xxhash_rust::xxh64::Xxh64;

use crate::{
    Error, Result,
    ogg::{PacketCursor, scan_pages},
};

pub struct ProbeInfo {
    pub duration_secs: f64,
    pub duration_frames: Option<u64>,
    pub sample_rate: u32,
    pub channels: usize,
    pub loop_start: Option<u64>,
    pub loop_end: Option<u64>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

pub(crate) fn open_format(path: &Path) -> Result<Box<dyn FormatReader>> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| Error::Format(e.to_string()))
}

/// The first audio track with a sample rate: its id, codec
/// parameters and container frame count.
fn select_audio_track(
    format: &dyn FormatReader,
) -> Result<(u32, &AudioCodecParameters, Option<u64>)> {
    format
        .tracks()
        .iter()
        .find_map(|t| {
            t.codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .filter(|p| p.sample_rate.is_some())
                .map(|p| (t.id, p, t.num_frames))
        })
        .ok_or_else(|| Error::Format("no audio track found".into()))
}

pub(crate) fn probe_track(path: &Path) -> Result<(AudioCodecParameters, u32, ProbeInfo)> {
    let (params, track_id, info) = probe_inner(path, true)?;
    Ok((params.expect("params kept"), track_id, info))
}

/// Probe a track's info, cloning the codec parameters (setup
/// header included) only when the caller will open a feeder
/// with them.
fn probe_inner(
    path: &Path,
    keep_params: bool,
) -> Result<(Option<AudioCodecParameters>, u32, ProbeInfo)> {
    let mut format = open_format(path)?;

    let (params, codec, track_id, sample_rate, channels, mut n_frames) = {
        let (track_id, audio_params, num_frames) = select_audio_track(&*format)?;
        (
            keep_params.then(|| audio_params.clone()),
            audio_params.codec,
            track_id,
            audio_params.sample_rate.unwrap_or(0),
            audio_params.channels.as_ref().map_or(2, Channels::count),
            num_frames,
        )
    };

    let mut loop_start = None;
    let mut loop_length = None;
    let mut loop_end = None;
    let mut title = None;
    let mut artist = None;
    let mut album = None;
    if let Some(rev) = format.metadata().current() {
        for tag in &rev.media.tags {
            if let Some(std) = &tag.std {
                match std {
                    StandardTag::TrackTitle(value) => title = non_empty(value.trim()),
                    StandardTag::Artist(value) => artist = non_empty(value.trim()),
                    StandardTag::Album(value) => album = non_empty(value.trim()),
                    _ => {}
                }
            }
            // Only the keys read here have their values touched:
            // stringifying every tag would copy large values
            // (embedded pictures, say) just to discard them.
            let key = &tag.raw.key;
            let value = &tag.raw.value;
            if key.eq_ignore_ascii_case("loopstart") {
                loop_start = raw_u64(value);
            } else if key.eq_ignore_ascii_case("looplength") {
                loop_length = raw_u64(value);
            } else if key.eq_ignore_ascii_case("loopend") {
                loop_end = raw_u64(value);
            } else if key.eq_ignore_ascii_case("title")
                && let Some(text) = raw_text(value)
            {
                title = non_empty(text.trim());
            } else if key.eq_ignore_ascii_case("artist")
                && let Some(text) = raw_text(value)
            {
                artist = non_empty(text.trim());
            } else if key.eq_ignore_ascii_case("album")
                && let Some(text) = raw_text(value)
            {
                album = non_empty(text.trim());
            }
        }
    }

    // Tag order in the file is not guaranteed (encoders reorder
    // comments), so the LOOPLENGTH fold happens after the scan.
    // An explicit LOOPEND wins over the folded value.
    if loop_end.is_none()
        && let (Some(start), Some(length)) = (loop_start, loop_length)
    {
        loop_end = start.checked_add(length);
    }

    // Loop tags are honored where they are a real convention:
    // Vorbis comments in Ogg and FLAC. Other formats loop whole
    // regardless of what their metadata claims; a WAV's loop
    // lives in its smpl chunk instead.
    if codec != CODEC_ID_VORBIS && codec != CODEC_ID_FLAC {
        loop_start = None;
        loop_end = None;
    }
    if loop_start.is_none()
        && let Some((start, end)) = wav_smpl_loop(path)
    {
        loop_start = Some(start);
        loop_end = Some(end);
    }

    // The container's frame count for AAC includes the encoder
    // priming; the edit list knows the playable span.
    if codec == CODEC_ID_AAC
        && let Some((_, total)) = isomp4_start_and_total(path, sample_rate)
    {
        n_frames = Some(total);
    }

    // Some Ogg files lack the EOS flag on their final page;
    // the demuxer then reports no frame count, but the last
    // page's granule position still carries the total.
    if n_frames.is_none() && codec == CODEC_ID_VORBIS {
        n_frames = File::open(path).ok().and_then(|file| {
            scan_pages(&file).ok().and_then(|pages| {
                pages
                    .iter()
                    .rev()
                    .find_map(|page| u64::try_from(page.granule).ok())
            })
        });
    }

    let duration_secs = match (n_frames, sample_rate) {
        (Some(frames), rate) if rate > 0 => frames as f64 / f64::from(rate),
        _ => 0.0,
    };
    Ok((
        params,
        track_id,
        ProbeInfo {
            duration_secs,
            duration_frames: n_frames,
            sample_rate,
            channels,
            loop_start,
            loop_end,
            title,
            artist,
            album,
        },
    ))
}

fn non_empty(text: &str) -> Option<String> {
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

/// A raw tag value as text, borrowing the string case. Binary
/// values have no text form worth keeping (their `Display` is a
/// hex dump), so they read as absent.
fn raw_text(value: &RawValue) -> Option<Cow<'_, str>> {
    match value {
        RawValue::String(text) => Some(Cow::Borrowed(text)),
        RawValue::Binary(_) => None,
        _ => Some(Cow::Owned(value.to_string())),
    }
}

/// A raw tag value as a frame count, for the loop tags.
fn raw_u64(value: &RawValue) -> Option<u64> {
    match value {
        RawValue::UnsignedInt(v) => Some(*v),
        RawValue::SignedInt(v) => u64::try_from(*v).ok(),
        RawValue::String(text) => text.trim().parse().ok(),
        RawValue::Binary(_) => None,
        _ => value.to_string().trim().parse().ok(),
    }
}

/// Probe a file's duration, format and loop tags without decoding it.
///
/// # Errors
///
/// Returns [`Error::Io`] if the file cannot be read and
/// [`Error::Format`] if no supported audio track is found.
pub fn probe_file(path: &Path) -> Result<ProbeInfo> {
    probe_inner(path, false).map(|(_, _, info)| info)
}

/// A track's persistent identity: the xxHash64 of its audio packets only, as
/// 16 lowercase hex characters.
///
/// Header packets are excluded, so the value is unchanged by metadata
/// edits — retitling a file or fixing its loop tags keeps its identity, as do
/// moves and renames. Only re-encoding the audio changes it.
///
/// # Errors
///
/// Returns [`Error::Io`] if the file cannot be read and
/// [`Error::Format`] if it contains no audio packets.
pub fn fingerprint(path: &Path) -> Result<String> {
    // Only the codec and track id are needed, so this skips the
    // metadata scan and the parameter clone a full probe does.
    let (codec, track_id): (AudioCodecId, u32) = {
        let format = open_format(path)?;
        let (track_id, params, _) = select_audio_track(&*format)?;
        (params.codec, track_id)
    };
    if codec == CODEC_ID_VORBIS {
        fingerprint_ogg(path)
    } else if codec == CODEC_ID_FLAC
        && let Some(fingerprint) = fingerprint_flac(path)
    {
        Ok(fingerprint)
    } else {
        fingerprint_demux(path, track_id)
    }
}

/// Fingerprint a native FLAC file by hashing its frame region
/// directly: every metadata block precedes the first frame, so
/// the bytes from there to EOF are exactly the packet sequence
/// the demuxer would return, without its per-packet buffer
/// churn and resync scans. `None` for anything that is not a
/// plain native FLAC stream (Ogg container, prepended or
/// appended tags, malformed headers), leaving those to the
/// demuxer path.
fn fingerprint_flac(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).ok()?;
    if &magic != b"fLaC" {
        return None;
    }
    // Skip the metadata blocks to the first frame.
    let mut pos = 4u64;
    loop {
        let mut header = [0u8; 4];
        file.read_exact(&mut header).ok()?;
        let last = header[0] & 0x80 != 0;
        let block_type = header[0] & 0x7f;
        let block_len = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        // STREAMINFO (34 bytes) must come first; type 127 is
        // invalid.
        if (pos == 4 && (block_type != 0 || block_len != 34)) || block_type == 127 {
            return None;
        }
        pos += 4 + block_len;
        if pos >= len {
            return None;
        }
        if last {
            break;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
    }
    // The frame region must start with a frame sync, and must
    // not carry an appended tag the demuxer would treat
    // differently.
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut sync = [0u8; 2];
    file.read_exact(&mut sync).ok()?;
    if sync[0] != 0xff || sync[1] & 0xfc != 0xf8 {
        return None;
    }
    if len >= 128 {
        file.seek(SeekFrom::Start(len - 128)).ok()?;
        let mut tag = [0u8; 3];
        file.read_exact(&mut tag).ok()?;
        if &tag == b"TAG" {
            return None;
        }
    }
    if len >= 32 {
        file.seek(SeekFrom::Start(len - 32)).ok()?;
        let mut tag = [0u8; 8];
        file.read_exact(&mut tag).ok()?;
        if &tag == b"APETAGEX" {
            return None;
        }
    }
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut hasher = Xxh64::new(0);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Some(format!("{:016x}", hasher.digest()))
}

fn fingerprint_ogg(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    let pages = scan_pages(&file)?;
    let mut cursor = PacketCursor::new();
    cursor.set_page(0, &pages);
    let mut hasher = Xxh64::new(0);
    let mut audio_packets = 0usize;
    while let Some(packet) = cursor.next_packet(&file, &pages)? {
        if !packet.partial && packet.data.first().is_some_and(|b| b & 1 == 0) {
            hasher.update(&packet.data);
            audio_packets += 1;
        }
        cursor.recycle(packet.data);
    }
    if audio_packets == 0 {
        return Err(Error::Format("no audio packets found".into()));
    }
    Ok(format!("{:016x}", hasher.digest()))
}

fn fingerprint_demux(path: &Path, track_id: u32) -> Result<String> {
    let mut format = open_format(path)?;
    let mut hasher = Xxh64::new(0);
    let mut audio_packets = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A clean end of stream is Ok(None); an error here
            // (a truncated file, say) means the hash would cover
            // only part of the file, which must not become the
            // track's identity.
            Err(e) => return Err(Error::Format(e.to_string())),
        };
        if packet.track_id == track_id {
            hasher.update(&packet.data);
            audio_packets += 1;
        }
    }
    if audio_packets == 0 {
        return Err(Error::Format("no audio packets found".into()));
    }
    Ok(format!("{:016x}", hasher.digest()))
}

/// An isomp4 edit list's account of a track's priming: the frames to
/// skip at the start (the encoder delay the first edit starts past)
/// and the playable frame count, converted with the file's own
/// timescales. `None` when the file has no usable edit list.
pub(crate) fn isomp4_start_and_total(path: &Path, sample_rate: u32) -> Option<(u64, u64)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    // Find the moov atom among the top-level atoms.
    let mut pos = 0u64;
    let (moov_start, moov_len) = loop {
        if pos + 8 > len {
            return None;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let mut size = u64::from(u32::from_be_bytes(header[0..4].try_into().ok()?));
        let mut header_len = 8u64;
        if size == 1 {
            let mut ext = [0u8; 8];
            file.read_exact(&mut ext).ok()?;
            size = u64::from_be_bytes(ext);
            header_len = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < header_len || pos + size > len {
            return None;
        }
        if &header[4..8] == b"moov" {
            break (pos + header_len, size - header_len);
        }
        pos += size;
    };
    if moov_len > 64 * 1024 * 1024 {
        return None;
    }
    let mut moov = vec![0u8; usize::try_from(moov_len).ok()?];
    file.seek(SeekFrom::Start(moov_start)).ok()?;
    file.read_exact(&mut moov).ok()?;

    let mut movie_timescale = None;
    let mut edit = None;
    for (kind, body) in child_atoms(&moov) {
        if kind == *b"mvhd" {
            movie_timescale = atom_timescale(body);
        } else if kind == *b"trak" && edit.is_none() {
            edit = track_edit(body);
        }
    }
    let (media_time, segment_duration, track_timescale) = edit?;
    let rate = u128::from(sample_rate);
    let delay = u128::from(media_time) * rate / u128::from(track_timescale);
    let total = u128::from(segment_duration) * rate / u128::from(movie_timescale?);
    if total == 0 || delay >= total {
        return None;
    }
    Some((u64::try_from(delay).ok()?, u64::try_from(total).ok()?))
}

/// The direct children of an atom body: (type, body) pairs.
fn child_atoms(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if size < 8 || pos + size > data.len() {
            break;
        }
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        out.push((kind, &data[pos + 8..pos + size]));
        pos += size;
    }
    out
}

/// The timescale field of an mvhd/mdhd atom body.
fn atom_timescale(body: &[u8]) -> Option<u32> {
    let offset = match body.first()? {
        0 => 12,
        1 => 20,
        _ => return None,
    };
    Some(u32::from_be_bytes(
        body.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// A trak's first edit with a positive media time, as (media time,
/// segment duration, the track's timescale). Both edit-list fields
/// are in their own timescales: the media time in the track's, the
/// segment duration in the movie's.
fn track_edit(trak: &[u8]) -> Option<(u64, u64, u32)> {
    let mut timescale = None;
    let mut edit = None;
    for (kind, body) in child_atoms(trak) {
        if kind == *b"mdia" {
            for (kind, body) in child_atoms(body) {
                if kind == *b"mdhd" {
                    timescale = atom_timescale(body);
                }
            }
        } else if kind == *b"edts" {
            for (kind, body) in child_atoms(body) {
                if kind == *b"elst" {
                    edit = edit_list_entry(body);
                }
            }
        }
    }
    let (media_time, segment_duration) = edit?;
    Some((media_time, segment_duration, timescale?))
}

/// The first elst entry that starts past the media start, as
/// (media time, segment duration).
fn edit_list_entry(body: &[u8]) -> Option<(u64, u64)> {
    let version = *body.first()?;
    let count = usize::try_from(u32::from_be_bytes(body.get(4..8)?.try_into().ok()?)).ok()?;
    let mut pos = 8usize;
    for _ in 0..count {
        let (duration, media_time, entry_len) = match version {
            0 => {
                let duration =
                    u64::from(u32::from_be_bytes(body.get(pos..pos + 4)?.try_into().ok()?));
                let media_time = i64::from(i32::from_be_bytes(
                    body.get(pos + 4..pos + 8)?.try_into().ok()?,
                ));
                (duration, media_time, 12)
            }
            1 => {
                let duration = u64::from_be_bytes(body.get(pos..pos + 8)?.try_into().ok()?);
                let media_time = i64::from_be_bytes(body.get(pos + 8..pos + 16)?.try_into().ok()?);
                (duration, media_time, 20)
            }
            _ => return None,
        };
        if media_time > 0 {
            return Some((u64::try_from(media_time).ok()?, duration));
        }
        pos += entry_len;
    }
    None
}

/// The first forward loop of a WAV file's `smpl` chunk, as
/// (start, end) frames with the end exclusive. The chunk's own
/// end is the last looped frame, hence the +1. Anything that
/// is not a RIFF/WAVE file, or has no usable loop, is `None`;
/// this never fails the probe.
fn wav_smpl_loop(path: &Path) -> Option<(u64, u64)> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }
    loop {
        let mut chunk = [0u8; 8];
        file.read_exact(&mut chunk).ok()?;
        let size = u64::from(u32::from_le_bytes(chunk[4..8].try_into().ok()?));
        if &chunk[0..4] == b"smpl" {
            // 36-byte header, then 24 bytes per loop:
            // cue point, type, start, end, fraction, play count.
            let mut body = vec![0u8; usize::try_from(size.min(36 + 24)).ok()?];
            file.read_exact(&mut body).ok()?;
            if body.len() < 36 + 24 {
                return None;
            }
            let loops = u32::from_le_bytes(body[28..32].try_into().ok()?);
            if loops == 0 {
                return None;
            }
            let field = |offset: usize| -> Option<u64> {
                Some(u64::from(u32::from_le_bytes(
                    body[offset..offset + 4].try_into().ok()?,
                )))
            };
            if field(36 + 4)? != 0 {
                return None; // not a forward loop
            }
            let start = field(36 + 8)?;
            let end = field(36 + 12)?.checked_add(1)?;
            return (start < end).then_some((start, end));
        }
        // Chunks are word-aligned.
        file.seek(SeekFrom::Current(i64::try_from(size + (size & 1)).ok()?))
            .ok()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn wav_with_smpl(loops: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut body = Vec::new();
        for _ in 0..7 {
            body.extend_from_slice(&0u32.to_le_bytes());
        }
        body.extend_from_slice(&u32::try_from(loops.len()).unwrap().to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        for &(kind, start, end) in loops {
            for value in [0, kind, start, end, 0, 0] {
                body.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        // An odd-sized chunk before smpl exercises the padding.
        wav.extend_from_slice(b"JUNK");
        wav.extend_from_slice(&3u32.to_le_bytes());
        wav.extend_from_slice(b"abc\0");
        wav.extend_from_slice(b"smpl");
        wav.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        wav.extend_from_slice(&body);
        wav
    }

    #[test]
    fn smpl_loop_end_is_inclusive() {
        let path = write_temp("loop-nest-smpl.wav", &wav_with_smpl(&[(0, 100, 199)]));
        assert_eq!(wav_smpl_loop(&path), Some((100, 200)));
    }

    #[test]
    fn smpl_without_forward_loop_is_none() {
        let path = write_temp("loop-nest-smpl-none.wav", &wav_with_smpl(&[]));
        assert_eq!(wav_smpl_loop(&path), None);
        let path = write_temp("loop-nest-smpl-pingpong.wav", &wav_with_smpl(&[(1, 0, 99)]));
        assert_eq!(wav_smpl_loop(&path), None);
    }

    #[test]
    fn non_wav_is_none() {
        let path = write_temp("loop-nest-not-wav.bin", b"fLaC....");
        assert_eq!(wav_smpl_loop(&path), None);
    }

    #[test]
    fn flac_fingerprint_hashes_the_frame_region_only() {
        fn flac(comment: &[u8], frames: &[u8]) -> Vec<u8> {
            let mut bytes = b"fLaC".to_vec();
            bytes.extend_from_slice(&[0x00, 0, 0, 34]);
            bytes.extend_from_slice(&[0u8; 34]);
            bytes.push(0x84);
            bytes.extend_from_slice(&u32::try_from(comment.len()).unwrap().to_be_bytes()[1..]);
            bytes.extend_from_slice(comment);
            bytes.extend_from_slice(frames);
            bytes
        }
        let frames: &[u8] = &[0xff, 0xf8, 1, 2, 3, 4, 5];
        let mut hasher = Xxh64::new(0);
        hasher.update(frames);
        let expected = format!("{:016x}", hasher.digest());

        let path = write_temp("loop-nest-fp.flac", &flac(b"title=a", frames));
        assert_eq!(fingerprint_flac(&path), Some(expected.clone()));
        // Retagging changes only the metadata blocks.
        let path = write_temp("loop-nest-fp-retagged.flac", &flac(b"title=longer", frames));
        assert_eq!(fingerprint_flac(&path), Some(expected));
        // Appended tags and non-FLAC files fall back.
        let mut tagged = flac(b"", frames);
        tagged.extend_from_slice(b"TAG");
        tagged.extend_from_slice(&[0u8; 125]);
        let path = write_temp("loop-nest-fp-tagged.flac", &tagged);
        assert_eq!(fingerprint_flac(&path), None);
        let path = write_temp("loop-nest-fp-not.flac", b"OggS....");
        assert_eq!(fingerprint_flac(&path), None);
    }

    #[test]
    fn raw_values_read_without_stringifying_binary() {
        use std::sync::Arc;

        let text = RawValue::String(Arc::new(" 123 ".to_owned()));
        assert_eq!(raw_u64(&text), Some(123));
        assert_eq!(raw_text(&text).as_deref(), Some(" 123 "));
        assert_eq!(raw_u64(&RawValue::UnsignedInt(45)), Some(45));
        assert_eq!(raw_u64(&RawValue::SignedInt(45)), Some(45));
        assert_eq!(raw_u64(&RawValue::SignedInt(-1)), None);
        let binary = RawValue::Binary(Arc::new(Box::from(&[0xffu8; 64][..])));
        assert_eq!(raw_u64(&binary), None);
        assert_eq!(raw_text(&binary), None);
    }
}
