use std::{fs::File, path::Path};

use symphonia::core::{
    audio::Channels,
    codecs::audio::AudioCodecParameters,
    formats::{FormatOptions, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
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

pub(crate) fn probe_track(path: &Path) -> Result<(AudioCodecParameters, u32, ProbeInfo)> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(
        Box::new(file),
        symphonia::core::io::MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| Error::Format(e.to_string()))?;

    let (params, track_id, sample_rate, channels, n_frames) = {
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
/// Header packets (the Vorbis id/comment/setup headers, whose first byte has
/// the low bit set) are excluded, so the value is unchanged by metadata
/// edits — retitling a file or fixing its loop tags keeps its identity, as do
/// moves and renames. Only re-encoding the audio changes it.
///
/// # Errors
///
/// Returns [`Error::Io`] if the file cannot be read and
/// [`Error::Format`] if it contains no audio packets.
pub fn fingerprint(path: &Path) -> Result<String> {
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
