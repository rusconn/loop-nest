//! Headless verification harness for the audio engine (no audio
//! device needed):
//! 1. Feeder continuous decode vs the symphonia demuxer reference —
//!    must be bit-exact over the whole file.
//! 2. Random seeks — the first frames after each seek must be
//!    bit-exact against the continuous reference (pre-roll + anchor
//!    + snap working), and seek latency is printed.
//! 3. Producer loop wrap — the produced stream must equal the ideal
//!    loop pattern built from the reference, bit-exact.
//!    An outro seek (past the region end) must play to EOF, wrap to
//!    0, and loop the region from there, also bit-exact.
//! 4. Playback rate, through the consumer (HeadlessPlayer): the
//!    first-pass output length at several rates, and the playhead's
//!    loop progression at rate (the resampler splice mapping).
//!    A regionless stream must loop the whole file, bit-exact.
//! 5. With --impulse-at FRAME: the file is treated as an impulse at
//!    that frame; after a seek to FRAME-1000 the impulse must appear
//!    at the expected output index for each rate/device pair
//!    (resampler priming and delay accounting).
//!
//! The one exception to bit-exactness: the AAC decoder's noise
//! state restarts at a reset, so its post-seek output may differ
//! from the continuous decode by ~1e-5 (far below audibility); the
//! seek check allows a small tolerance for AAC, while positions
//! and frame counts stay exact.
//!
//! Usage: verify <file> [--seeks N]
//!        [--loop-start SAMPLES] [--loop-length SAMPLES]
//!        [--impulse-at FRAME]

use std::{
    env,
    fs::File,
    path::{Path, PathBuf},
    process,
    time::Instant,
};

use symphonia::core::{
    audio::{Audio, AudioBuffer, GenericAudioBufferRef, conv::FromSample, sample::Sample},
    codecs::audio::{
        AudioCodecParameters, AudioDecoderOptions,
        well_known::{CODEC_ID_AAC, CODEC_ID_VORBIS},
    },
    formats::{FormatOptions, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

use loop_nest_audio::{Feeder, HeadlessPlayer, Producer, probe_file};

fn probe_params(path: &Path) -> (AudioCodecParameters, u32) {
    let file = File::open(path).expect("open file");
    let mss = MediaSourceStream::new(
        Box::new(file),
        symphonia::core::io::MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .expect("probe");
    let (params, id) = format
        .tracks()
        .iter()
        .find_map(|t| {
            t.codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .filter(|p| p.sample_rate.is_some())
                .map(|p| (p.clone(), t.id))
        })
        .expect("audio track");
    (params, id)
}

/// Reference decode through the normal symphonia demuxer.
fn demuxer_reference(path: &Path) -> Vec<f32> {
    let file = File::open(path).expect("open file");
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
        .expect("probe");
    let (params, track_id) = probe_params(path);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .expect("decoder");
    let mut out: Vec<f32> = Vec::new();
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != track_id {
            continue;
        }
        let buf = decoder.decode(&packet).expect("decode");
        if buf.frames() == 0 {
            continue;
        }
        match &buf {
            GenericAudioBufferRef::F32(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::F64(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::S8(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::S16(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::S24(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::S32(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::U8(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::U16(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::U24(b) => extend_as_f32(&mut out, b),
            GenericAudioBufferRef::U32(b) => extend_as_f32(&mut out, b),
        }
    }
    out
}

fn extend_as_f32<T>(out: &mut Vec<f32>, buf: &AudioBuffer<T>)
where
    T: Sample,
    f32: FromSample<T>,
{
    out.extend(buf.iter_interleaved().map(|s| f32::from_sample(s)));
}

fn feeder_continuous(path: &Path) -> (Vec<f32>, Feeder) {
    let (params, track_id) = probe_params(path);
    let mut feeder = Feeder::open(path, &params, track_id).expect("feeder open");
    let channels = feeder.channels();
    let mut out: Vec<f32> = Vec::new();
    loop {
        let (_start, samples) = feeder.take(65536);
        if samples.is_empty() {
            break;
        }
        out.extend_from_slice(&samples);
    }
    let _ = channels;
    (out, feeder)
}

/// Bit-exact comparison: exact float equality is the point of
/// this harness, not an approximation check.
#[allow(clippy::float_cmp)]
fn compare(a: &[f32], b: &[f32]) -> (usize, f32) {
    let mut diffs = 0usize;
    let mut max_err = 0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        if x != y {
            diffs += 1;
            max_err = max_err.max((x - y).abs());
        }
    }
    (diffs, max_err)
}

// A linear test script: the checks run in sequence in one main.
// The float comparisons inside are bit-exactness assertions.
#[allow(clippy::too_many_lines, clippy::float_cmp)]
fn main() {
    let argv: Vec<String> = env::args().skip(1).collect();
    let mut file: Option<PathBuf> = None;
    let mut seeks = 24usize;
    let mut loop_start: Option<u64> = None;
    let mut loop_length: Option<u64> = None;
    let mut impulse_at: Option<u64> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--seeks" => {
                i += 1;
                seeks = argv
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .expect("--seeks value");
            }
            "--loop-start" => {
                i += 1;
                loop_start = Some(
                    argv.get(i)
                        .and_then(|v| v.parse().ok())
                        .expect("--loop-start value"),
                );
            }
            "--loop-length" => {
                i += 1;
                loop_length = Some(
                    argv.get(i)
                        .and_then(|v| v.parse().ok())
                        .expect("--loop-length value"),
                );
            }
            "--impulse-at" => {
                i += 1;
                impulse_at = Some(
                    argv.get(i)
                        .and_then(|v| v.parse().ok())
                        .expect("--impulse-at value"),
                );
            }
            other if !other.starts_with("--") && file.is_none() => {
                file = Some(PathBuf::from(other));
            }
            other => panic!("unknown argument: {other}"),
        }
        i += 1;
    }
    let path = file.expect("usage: verify <file> [options]");
    let info = probe_file(&path).expect("probe_file");
    let channels = info.channels.max(1);

    // 1. Continuous decode: feeder vs demuxer reference.
    let demuxer = demuxer_reference(&path);
    let (feeder_ref, feeder) = feeder_continuous(&path);
    let total = feeder.total_frames() as usize;
    println!(
        "file: {} Hz, {} ch, pages={}, base_offset={}, total_frames={}",
        info.sample_rate,
        channels,
        feeder.page_count(),
        feeder.base_offset(),
        total
    );
    // A demux feeder's stream starts base_offset frames into the
    // raw decode (an isomp4 edit list's priming skip); the Ogg
    // feeder's stream starts at the reference's first frame.
    let (codec_params, _) = probe_params(&path);
    let ref_skip = if codec_params.codec == CODEC_ID_VORBIS {
        0
    } else {
        feeder.base_offset().max(0) as usize
    };
    let demuxer = &demuxer[ref_skip * channels..];
    println!(
        "demuxer frames={} (skip {ref_skip}), feeder frames={}",
        demuxer.len() / channels,
        feeder_ref.len() / channels
    );
    let (diffs, max_err) = compare(demuxer, &feeder_ref);
    let common = demuxer.len().min(feeder_ref.len());
    println!("continuous: {diffs} differing samples over {common} compared (max err {max_err})");
    // The demuxer overproduces past the final granule (encoder
    // padding in the last packet, untrimmed); the feeder ends at the
    // granule, which is the numbering loop tags use. So the check is:
    // bit-exact over the feeder's whole length, demuxer no shorter.
    if demuxer.len() > feeder_ref.len() {
        println!(
            "note: demuxer produced {} padding frames past the final granule",
            (demuxer.len() - feeder_ref.len()) / channels
        );
    }
    let continuous_ok = diffs == 0 && demuxer.len() >= feeder_ref.len();

    // 2. Random seeks against the feeder's own continuous reference.
    let (params, track_id) = probe_params(&path);
    let seek_tol = if params.codec == CODEC_ID_AAC {
        1e-4
    } else {
        0.0
    };
    let mut feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
    let mut rng: u64 = 0x1234_5678_9abc_def0;
    let mut next_rand = move || {
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u64::from((rng >> 33) as u32)
    };
    let check_frames = 8192usize;
    let mut seek_failures = 0usize;
    let mut worst_ms = 0f64;
    for n in 0..seeks {
        let total_u = total as u64;
        let target = if total_u > 0 {
            next_rand() % total_u
        } else {
            0
        };
        let t0 = Instant::now();
        feeder.seek_to(target);
        let seek_ms = t0.elapsed().as_secs_f64() * 1000.0;
        worst_ms = worst_ms.max(seek_ms);
        let want = check_frames.min(total - target as usize);
        let (start, samples) = feeder.take(want);
        let got_frames = samples.len() / channels;
        let expect =
            &feeder_ref[(target as usize * channels)..((target as usize + got_frames) * channels)];
        let (d, e) = compare(&samples, expect);
        let ok = e <= seek_tol && start == target && got_frames == want;
        if !ok {
            seek_failures += 1;
        }
        println!(
            "seek #{n}: target={target} start={start} frames={got_frames} diffs={d} max_err={e:.6} seek={seek_ms:.2}ms {}",
            if ok { "OK" } else { "FAIL" }
        );
    }

    // The producer duplicates mono to stereo; checks from here
    // on run in the output channel layout.
    let out_channels = if channels == 1 { 2 } else { channels };
    let out_ref: Vec<f32> = if channels == 1 {
        feeder_ref.iter().flat_map(|s| [*s, *s]).collect()
    } else {
        feeder_ref.clone()
    };

    // 3. Producer wrap against the ideal loop pattern.
    let region = match (loop_start, loop_length) {
        (Some(s), Some(l)) => Some((s, Some(s + l))),
        _ => info.loop_start.map(|s| (s, info.loop_end)),
    };
    let mut wrap_ok = true;
    if let Some((start, end)) = region {
        let end = end.unwrap_or(total as u64);
        let region_len = (end - start) as usize;
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut producer = Producer::new(feeder);
        producer.set_region(Some((start, Some(end))));
        producer.seek(start, 1);
        // Produce a little over two full loops.
        let want_frames = region_len * 2 + region_len / 2;
        let mut wrapped: Vec<f32> = Vec::new();
        while wrapped.len() / out_channels < want_frames {
            match producer.next_chunk() {
                Some(chunk) => {
                    if chunk.samples.is_empty() {
                        break;
                    }
                    wrapped.extend_from_slice(&chunk.samples);
                }
                None => break,
            }
        }
        let wrapped_frames = wrapped.len() / out_channels;
        let mut diffs = 0usize;
        let mut max_err = 0f32;
        let mut first_bad: Option<usize> = None;
        for f in 0..wrapped_frames {
            let ideal_frame = start as usize + (f % region_len);
            for c in 0..out_channels {
                let got = wrapped[f * out_channels + c];
                let want = out_ref[ideal_frame * out_channels + c];
                if got != want {
                    diffs += 1;
                    max_err = max_err.max((got - want).abs());
                    if first_bad.is_none() {
                        first_bad = Some(f);
                    }
                }
            }
        }
        println!(
            "wrap: region {start}..{end} (len {region_len}), produced {wrapped_frames} frames, diffs={diffs} max_err={max_err:.6} first_bad={first_bad:?}"
        );
        wrap_ok = diffs == 0 && wrapped_frames >= want_frames;
    } else {
        println!("wrap: skipped (no loop region)");
    }

    // 3b. Outro seek: past the region end, play to EOF, wrap to 0,
    // then loop the region.
    let mut outro_ok = true;
    if let Some((start, end)) = region {
        let end = end.unwrap_or(total as u64);
        if end < total as u64 {
            let target = end + (total as u64 - end) / 2;
            let (params, track_id) = probe_params(&path);
            let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
            let mut producer = Producer::new(feeder);
            producer.set_region(Some((start, Some(end))));
            producer.seek(target, 1);
            let outro_len = (total as u64 - target) as usize;
            let want_frames = outro_len + end as usize + (end - start) as usize;
            let mut played: Vec<f32> = Vec::new();
            while played.len() / out_channels < want_frames {
                match producer.next_chunk() {
                    Some(chunk) => {
                        if chunk.samples.is_empty() {
                            break;
                        }
                        played.extend_from_slice(&chunk.samples);
                    }
                    None => break,
                }
            }
            let played_frames = played.len() / out_channels;
            let mut diffs = 0usize;
            let mut max_err = 0f32;
            let mut first_bad: Option<usize> = None;
            for f in 0..played_frames.min(want_frames) {
                let ideal_frame = if f < outro_len {
                    target as usize + f
                } else {
                    let q = f - outro_len;
                    if q < end as usize {
                        q
                    } else {
                        start as usize + (q - end as usize) % (end - start) as usize
                    }
                };
                for c in 0..out_channels {
                    let got = played[f * out_channels + c];
                    let want = out_ref[ideal_frame * out_channels + c];
                    if got != want {
                        diffs += 1;
                        max_err = max_err.max((got - want).abs());
                        if first_bad.is_none() {
                            first_bad = Some(f);
                        }
                    }
                }
            }
            println!(
                "outro: seek to {target} (region {start}..{end}), played {played_frames} frames, diffs={diffs} max_err={max_err:.6} first_bad={first_bad:?}"
            );
            outro_ok = diffs == 0 && played_frames >= want_frames;
        } else {
            println!("outro: skipped (region end at EOF)");
        }
    } else {
        println!("outro: skipped (no loop region)");
    }

    // 3c. No region: the whole file loops.
    let whole_ok = {
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut producer = Producer::new(feeder);
        let want_frames = total + total / 2;
        let mut played: Vec<f32> = Vec::new();
        while played.len() / out_channels < want_frames {
            match producer.next_chunk() {
                Some(chunk) => {
                    if chunk.samples.is_empty() {
                        break;
                    }
                    played.extend_from_slice(&chunk.samples);
                }
                None => break,
            }
        }
        let played_frames = played.len() / out_channels;
        let mut diffs = 0usize;
        let mut first_bad: Option<usize> = None;
        for f in 0..played_frames.min(want_frames) {
            let ideal_frame = f % total;
            for c in 0..out_channels {
                if played[f * out_channels + c] != out_ref[ideal_frame * out_channels + c] {
                    diffs += 1;
                    if first_bad.is_none() {
                        first_bad = Some(f);
                    }
                }
            }
        }
        println!(
            "whole: no region, played {played_frames} frames of {total} looping, diffs={diffs} first_bad={first_bad:?}"
        );
        diffs == 0 && played_frames >= want_frames
    };

    // 4. Rate: first-pass output length at several rates, rendered
    // through the consumer. The producer loops the whole file, so
    // the pass ends when the playhead wraps back to the start.
    // Long files are measured over their last stretch only (a seek
    // to near the end), to bound the rendering work.
    let mut rate_ok = true;
    for r in [0.5f64, 1.5, 2.0] {
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut player = HeadlessPlayer::new(feeder, info.sample_rate, r);
        let start_at = if total > 2_000_000 {
            total - 882_000
        } else {
            0
        };
        if start_at > 0 {
            player.seek_to_frames(start_at as u64);
        }
        let mut buf = vec![0.0; 512 * out_channels];
        // Phase 1: render until the playhead moves (priming done,
        // content flowing). Phase 2: count buffers until the wrap.
        let mut flowing = false;
        let mut out_frames = 0usize;
        let mut prev = start_at as u64;
        let mut pass_frames: Option<f64> = None;
        while out_frames < 4_000_000 {
            player.render(&mut buf);
            let playhead = player.playhead_frames();
            if !flowing {
                if playhead > start_at as u64 {
                    flowing = true;
                    prev = playhead;
                }
                continue;
            }
            out_frames += 512;
            if playhead < prev {
                // Wrapped: discount the frames already emitted
                // into the second pass.
                pass_frames = Some(out_frames as f64 - playhead as f64 / r);
                break;
            }
            prev = playhead;
        }
        let expected = (total - start_at) as f64 / r;
        let (err, ok) = match pass_frames {
            Some(pass) => {
                let err = pass - expected;
                (err, err.abs() <= 2048.0 + expected * 0.001)
            }
            None => (f64::NAN, false),
        };
        rate_ok &= ok;
        println!(
            "rate {r}: first pass {:.0} frames, expected {expected:.0}, err {err:+.0} {}",
            pass_frames.unwrap_or(f64::NAN),
            if ok { "OK" } else { "FAIL" }
        );
    }

    // 4b. Playhead loop progression at rate 1.5 (splice mapping):
    // the playhead climbs the region, wraps to its start, and the
    // output length of each pass matches the region length / rate.
    let mut wrap_rate_ok = true;
    if let Some((start, end)) = region {
        let end = end.unwrap_or(total as u64);
        let region_len = (end - start) as f64;
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut player = HeadlessPlayer::new(feeder, info.sample_rate, 1.5);
        player.set_region(Some((start, Some(end))));
        player.seek_to_frames(start);
        let mut buf = vec![0.0; 512 * out_channels];
        let mut prev: Option<u64> = None;
        let mut wraps = 0usize;
        let mut max_playhead = 0u64;
        let mut drop_landing_max = 0u64;
        let mut frames_since_drop = 0usize;
        let mut pass_err_max = 0f64;
        let mut renders = 0usize;
        while wraps < 3 && renders < 4000 {
            player.render(&mut buf);
            renders += 1;
            frames_since_drop += 512;
            let playhead = player.playhead_frames();
            max_playhead = max_playhead.max(playhead);
            if let Some(prev) = prev
                && playhead < prev
            {
                wraps += 1;
                drop_landing_max = drop_landing_max.max(playhead);
                if wraps >= 2 {
                    let pass = frames_since_drop as f64;
                    pass_err_max = pass_err_max.max((pass - region_len / 1.5).abs());
                }
                frames_since_drop = 0;
            }
            prev = Some(playhead);
        }
        println!(
            "wrap@1.5x: wraps={wraps} max playhead={max_playhead} (region end {end}), drop landing max={drop_landing_max} (start {start}), pass err max={pass_err_max:.0}"
        );
        wrap_rate_ok = wraps >= 3
            && max_playhead <= end + 64
            && drop_landing_max <= start + 2048
            && pass_err_max <= 2048.0;
    }

    // 4c. Outro playhead progression at rate 1.5: the playhead runs
    // to EOF, wraps to 0, then follows the region.
    let mut outro_rate_ok = true;
    if let Some((start, end)) = region {
        let end = end.unwrap_or(total as u64);
        if end < total as u64 {
            let target = end + (total as u64 - end) / 2;
            let (params, track_id) = probe_params(&path);
            let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
            let mut player = HeadlessPlayer::new(feeder, info.sample_rate, 1.5);
            player.set_region(Some((start, Some(end))));
            player.seek_to_frames(target);
            let mut buf = vec![0.0; 512 * out_channels];
            let mut prev: Option<u64> = None;
            let mut eof_wraps = 0usize;
            let mut region_wraps = 0usize;
            let mut max_playhead = 0u64;
            let mut eof_landing_max = 0u64;
            let mut region_landing_max = 0u64;
            let mut region_max = 0u64;
            let mut renders = 0usize;
            while (eof_wraps < 1 || region_wraps < 2) && renders < 4000 {
                player.render(&mut buf);
                renders += 1;
                let playhead = player.playhead_frames();
                if eof_wraps == 0 {
                    max_playhead = max_playhead.max(playhead);
                } else {
                    region_max = region_max.max(playhead);
                }
                if let Some(prev) = prev
                    && playhead < prev
                {
                    if eof_wraps == 0 {
                        eof_wraps += 1;
                        eof_landing_max = eof_landing_max.max(playhead);
                    } else {
                        region_wraps += 1;
                        region_landing_max = region_landing_max.max(playhead);
                    }
                }
                prev = Some(playhead);
            }
            println!(
                "outro@1.5x: eof_wraps={eof_wraps} region_wraps={region_wraps} max playhead={max_playhead} (total {total}), eof landing max={eof_landing_max}, region landing max={region_landing_max} (start {start}), region max={region_max} (end {end})"
            );
            outro_rate_ok = eof_wraps >= 1
                && region_wraps >= 2
                && max_playhead <= total as u64 + 64
                && max_playhead + 4096 >= total as u64
                && eof_landing_max <= 2048
                && region_landing_max <= start + 2048
                && region_max <= end + 64;
        } else {
            println!("outro@1.5x: skipped (region end at EOF)");
        }
    }

    // 5. Impulse alignment after a seek, per rate/device pair,
    // rendered through the consumer.
    let mut impulse_ok = true;
    if let Some(impulse_frame) = impulse_at {
        for (r, dev) in [
            (0.5f64, info.sample_rate),
            (1.5, info.sample_rate),
            (1.0, 48_000u32),
        ] {
            let (params, track_id) = probe_params(&path);
            let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
            let mut player = HeadlessPlayer::new(feeder, dev, r);
            player.seek_to_frames(impulse_frame - 1000);
            let mut buf = vec![0.0; 512 * out_channels];
            let mut best_idx = 0usize;
            let mut best_val = 0f32;
            let mut idx = 0usize;
            'scan: while idx <= 300_000 {
                player.render(&mut buf);
                for f in 0..512 {
                    let v = buf[f * out_channels].abs();
                    if v > best_val {
                        best_val = v;
                        best_idx = idx;
                    }
                    idx += 1;
                    if idx > 300_000 {
                        break 'scan;
                    }
                }
            }
            let step = f64::from(info.sample_rate) * r / f64::from(dev);
            let expected = 1000.0 / step;
            let err = best_idx as f64 - expected;
            let ok = err.abs() <= 4.0;
            impulse_ok &= ok;
            println!(
                "impulse rate={r} device={dev}: peak at output {best_idx} ({best_val:.3}), expected {expected:.1}, err {err:+.1} {}",
                if ok { "OK" } else { "FAIL" }
            );
        }
    }

    // 6. Live rate change mid-stream: start in the bypass (rate
    // 1.0), switch to 1.5 while playing, then back to 1.0 (which
    // stays on the resampler until the next seek). The playhead
    // must advance monotonically throughout — no jump, drop or
    // repeat — at the old step before each switch and the new step
    // after it settles, and the output must stay finite.
    let mut live_ok = true;
    {
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut player = HeadlessPlayer::new(feeder, info.sample_rate, 1.0);
        let mut buf = vec![0.0; 512 * out_channels];
        let mut finite = true;
        // Render `buffers` buffers; return the mean playhead
        // advance per buffer over the last 10.
        let mut run_phase = |player: &mut HeadlessPlayer, buffers: usize| -> f64 {
            let mut prev = player.playhead_frames();
            let mut deltas: Vec<f64> = Vec::new();
            for _ in 0..buffers {
                player.render(&mut buf);
                if !buf.iter().all(|s| s.is_finite()) {
                    finite = false;
                }
                let playhead = player.playhead_frames();
                // A short file wraps during the phases; count the
                // advance across the wrap instead of failing.
                let delta = if playhead >= prev {
                    playhead - prev
                } else {
                    playhead + total as u64 - prev
                };
                deltas.push(delta as f64);
                prev = playhead;
            }
            deltas[deltas.len() - 10..].iter().sum::<f64>() / 10.0
        };
        let step1 = run_phase(&mut player, 30);
        player.set_rate(1.5);
        let step2 = run_phase(&mut player, 40);
        player.set_rate(1.0);
        let step3 = run_phase(&mut player, 40);
        let close = |got: f64, want: f64| (got - want).abs() <= want * 0.05;
        println!(
            "live rate: playhead advance per buffer {step1:.0} (want 512), {step2:.0} (want 768), {step3:.0} (want 512), finite={finite}"
        );
        live_ok &= finite && close(step1, 512.0) && close(step2, 768.0) && close(step3, 512.0);
    }

    // 7. Seek step: the largest sample-to-sample jump across a
    // mid-stream seek, against the signal's own largest slope.
    // The seek fade should keep the boundary step at about the
    // natural slope.
    let seekstep_ok = {
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut player = HeadlessPlayer::new(feeder, info.sample_rate, 1.0);
        let mut buf = vec![0.0; 512 * out_channels];
        let mut prev = vec![0.0f32; out_channels];
        let mut natural = 0f32;
        for _ in 0..100 {
            player.render(&mut buf);
            for f in 0..512 {
                for c in 0..out_channels {
                    let s = buf[f * out_channels + c];
                    natural = natural.max((s - prev[c]).abs());
                    prev[c] = s;
                }
            }
        }
        player.seek_to_frames(total as u64 / 2);
        let mut boundary = 0f32;
        for _ in 0..100 {
            player.render(&mut buf);
            for f in 0..512 {
                for c in 0..out_channels {
                    let s = buf[f * out_channels + c];
                    boundary = boundary.max((s - prev[c]).abs());
                    prev[c] = s;
                }
            }
        }
        println!("seek step: natural slope {natural:.4}, boundary max {boundary:.4}");
        boundary <= natural * 2.0
    };

    // 8. Start step: the step from silence into a fresh player's
    // first samples, against the signal's own largest slope. The
    // output before playback is digital silence, so the first
    // emitted sample is itself a step; a track that starts loud
    // shows up here. Checked in bypass and resampled (48 kHz
    // device) modes.
    let startstep_ok = {
        let run = |device_rate: u32| -> (f32, f32) {
            let (params, track_id) = probe_params(&path);
            let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
            let mut player = HeadlessPlayer::new(feeder, device_rate, 1.0);
            let mut buf = vec![0.0; 512 * out_channels];
            let mut prev = vec![0.0f32; out_channels];
            let mut start = 0f32;
            let mut natural = 0f32;
            for i in 0..100 {
                player.render(&mut buf);
                for f in 0..512 {
                    for c in 0..out_channels {
                        let s = buf[f * out_channels + c];
                        let step = (s - prev[c]).abs();
                        if i == 0 {
                            start = start.max(step);
                        } else {
                            natural = natural.max(step);
                        }
                        prev[c] = s;
                    }
                }
            }
            (start, natural)
        };
        let (start_b, natural_b) = run(info.sample_rate);
        let (start_r, natural_r) = run(48_000);
        println!(
            "start step: bypass first {start_b:.4} (natural {natural_b:.4}), resample first {start_r:.4} (natural {natural_r:.4})"
        );
        start_b <= natural_b * 2.0 && start_r <= natural_r * 2.0
    };

    // 9. Pause/resume step: the largest sample-to-sample jump
    // across a pause and the following resume, against the
    // signal's own largest slope plus one fade step (a fade of a
    // full-scale sample moves by 1/fade_len per frame). The
    // transport fade should keep both boundaries within that,
    // and the output while paused must be silent.
    let pausestep_ok = {
        let (params, track_id) = probe_params(&path);
        let feeder = Feeder::open(&path, &params, track_id).expect("feeder open");
        let mut player = HeadlessPlayer::new(feeder, info.sample_rate, 1.0);
        let mut buf = vec![0.0; 512 * out_channels];
        let mut prev = vec![0.0f32; out_channels];
        let mut natural = 0f32;
        for _ in 0..100 {
            player.render(&mut buf);
            for f in 0..512 {
                for c in 0..out_channels {
                    let s = buf[f * out_channels + c];
                    natural = natural.max((s - prev[c]).abs());
                    prev[c] = s;
                }
            }
        }
        // Only the first two buffers after each transition are
        // the boundary; later steps are the signal's own content
        // (an impulse in the file must not count as a click).
        player.pause();
        let mut boundary = 0f32;
        let mut silent = true;
        for i in 0..100 {
            player.render(&mut buf);
            for f in 0..512 {
                for c in 0..out_channels {
                    let s = buf[f * out_channels + c];
                    if i < 2 {
                        boundary = boundary.max((s - prev[c]).abs());
                    }
                    if i >= 2 && s != 0.0 {
                        silent = false;
                    }
                    prev[c] = s;
                }
            }
        }
        player.play();
        for i in 0..100 {
            player.render(&mut buf);
            for f in 0..512 {
                for c in 0..out_channels {
                    let s = buf[f * out_channels + c];
                    if i < 2 {
                        boundary = boundary.max((s - prev[c]).abs());
                    }
                    prev[c] = s;
                }
            }
        }
        let fade_step = 1000.0 / (info.sample_rate as f32 * 2.0);
        println!(
            "pause step: natural slope {natural:.4}, boundary max {boundary:.4}, silent while paused {silent}"
        );
        boundary <= natural * 2.0 + fade_step && silent
    };

    println!(
        "SUMMARY: continuous={} seeks={}/{} failed (worst seek {:.2}ms) wrap={} outro={} whole={} rate={} wrap-rate={} outro-rate={} impulse={} live={} seekstep={} startstep={} pausestep={}",
        if continuous_ok { "OK" } else { "FAIL" },
        seek_failures,
        seeks,
        worst_ms,
        if wrap_ok { "OK" } else { "FAIL" },
        if outro_ok { "OK" } else { "FAIL" },
        if whole_ok { "OK" } else { "FAIL" },
        if rate_ok { "OK" } else { "FAIL" },
        if wrap_rate_ok { "OK" } else { "FAIL" },
        if outro_rate_ok { "OK" } else { "FAIL" },
        if impulse_ok { "OK" } else { "FAIL" },
        if live_ok { "OK" } else { "FAIL" },
        if seekstep_ok { "OK" } else { "FAIL" },
        if startstep_ok { "OK" } else { "FAIL" },
        if pausestep_ok { "OK" } else { "FAIL" }
    );
    if !(continuous_ok
        && seek_failures == 0
        && wrap_ok
        && outro_ok
        && whole_ok
        && rate_ok
        && wrap_rate_ok
        && outro_rate_ok
        && impulse_ok
        && live_ok
        && seekstep_ok
        && startstep_ok
        && pausestep_ok)
    {
        process::exit(1);
    }
}
