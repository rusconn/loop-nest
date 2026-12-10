use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use symphonia::core::{
    audio::Channels,
    codecs::audio::{
        AudioCodecParameters,
        well_known::{CODEC_ID_AAC, CODEC_ID_VORBIS},
    },
    formats::{FormatOptions, FormatReader, probe::Hint},
    io::{MediaSourceStream, MediaSourceStreamOptions},
    meta::{MetadataOptions, StandardTag},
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

pub(crate) fn probe_track(path: &Path) -> Result<(AudioCodecParameters, u32, ProbeInfo)> {
    let mut format = open_format(path)?;

    let (params, track_id, sample_rate, channels, mut n_frames) = {
        let (track, audio_params) = format
            .tracks()
            .iter()
            .find_map(|t| {
                t.codec_params
                    .as_ref()
                    .and_then(|p| p.audio())
                    .filter(|p| p.sample_rate.is_some())
                    .map(|p| (t, p))
            })
            .ok_or_else(|| Error::Format("no audio track found".into()))?;
        (
            audio_params.clone(),
            track.id,
            audio_params.sample_rate.unwrap_or(0),
            audio_params.channels.as_ref().map_or(2, Channels::count),
            track.num_frames,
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
            let key = tag.raw.key.to_ascii_lowercase();
            let text = tag.raw.value.to_string();
            let text = text.trim();
            match key.as_str() {
                "loopstart" => loop_start = text.parse::<u64>().ok(),
                "looplength" => loop_length = text.parse::<u64>().ok(),
                "loopend" => loop_end = text.parse::<u64>().ok(),
                "title" => title = non_empty(text),
                "artist" => artist = non_empty(text),
                "album" => album = non_empty(text),
                _ => {}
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

    // Loop tags are honored for Vorbis only; other formats loop
    // whole regardless of what their metadata claims.
    if params.codec != CODEC_ID_VORBIS {
        loop_start = None;
        loop_end = None;
    }

    // The container's frame count for AAC includes the encoder
    // priming; the edit list knows the playable span.
    if params.codec == CODEC_ID_AAC
        && let Some((_, total)) = isomp4_start_and_total(path, sample_rate)
    {
        n_frames = Some(total);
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

/// Probe a file's duration, format and loop tags without decoding it.
///
/// # Errors
///
/// Returns [`Error::Io`] if the file cannot be read and
/// [`Error::Format`] if no supported audio track is found.
pub fn probe_file(path: &Path) -> Result<ProbeInfo> {
    probe_track(path).map(|(_, _, info)| info)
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
    let (params, track_id, _info) = probe_track(path)?;
    if params.codec == CODEC_ID_VORBIS {
        fingerprint_ogg(path)
    } else {
        fingerprint_demux(path, track_id)
    }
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
    while let Ok(Some(packet)) = format.next_packet() {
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
