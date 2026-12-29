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
//!    loop progression at rate (the resampler splice mapping), for
//!    both resampling kinds. A regionless stream must loop the
//!    whole file, bit-exact.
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
use loop_nest_core::Resampling;

/// What every check needs: the file, its shape, the continuous
/// reference decode, and the loop region.
struct Ctx {
    path: PathBuf,
    sample_rate: u32,
    channels: usize,
    /// The producer duplicates mono to stereo; consumer checks
    /// run in the output channel layout.
    out_channels: usize,
    total: usize,
    region: Option<(u64, Option<u64>)>,
    /// The feeder's continuous decode, in file channels.
    feeder_ref: Vec<f32>,
    /// The same, in output channels.
    out_ref: Vec<f32>,
}

impl Ctx {
    fn open_feeder(&self) -> Feeder {
        let (params, track_id) = probe_params(&self.path);
        Feeder::open(&self.path, &params, track_id).expect("feeder open")
    }

    fn open_player(&self, device_rate: u32, rate: f64, resampling: Resampling) -> HeadlessPlayer {
        HeadlessPlayer::new(self.open_feeder(), device_rate, rate, resampling)
    }

    fn region_end(&self) -> Option<(u64, u64)> {
        self.region
            .map(|(start, end)| (start, end.unwrap_or(self.total as u64)))
    }
}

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
    let mut out: Vec<f32> = Vec::new();
    loop {
        let (_start, samples) = feeder.take(65536);
        if samples.is_empty() {
            break;
        }
        out.extend_from_slice(&samples);
    }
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

/// Collect producer output until `want_frames` are in hand (or
/// the stream ends).
fn collect_producer(producer: &mut Producer, out_channels: usize, want_frames: usize) -> Vec<f32> {
    let mut played: Vec<f32> = Vec::new();
    while played.len() / out_channels < want_frames {
        match producer.next_chunk() {
            Some(chunk) if !chunk.samples.is_empty() => {
                played.extend_from_slice(&chunk.samples);
            }
            _ => break,
        }
    }
    played
}

/// Compare played frames against the ideal pattern: `ideal`
/// maps a played frame index to the reference frame it must
/// equal, bit-exact. Returns (diffs, `max_err`, `first_bad`).
#[allow(clippy::float_cmp)]
fn compare_ideal(
    ctx: &Ctx,
    played: &[f32],
    frames: usize,
    ideal: impl Fn(usize) -> usize,
) -> (usize, f32, Option<usize>) {
    let mut diffs = 0usize;
    let mut max_err = 0f32;
    let mut first_bad: Option<usize> = None;
    for f in 0..frames {
        let ideal_frame = ideal(f);
        for c in 0..ctx.out_channels {
            let got = played[f * ctx.out_channels + c];
            let want = ctx.out_ref[ideal_frame * ctx.out_channels + c];
            if got != want {
                diffs += 1;
                max_err = max_err.max((got - want).abs());
                if first_bad.is_none() {
                    first_bad = Some(f);
                }
            }
        }
    }
    (diffs, max_err, first_bad)
}

/// Render `buffers` buffers, tracking the largest
/// sample-to-sample step per channel from `prev` (updated in
/// place). Steps in the first `boundary_buffers` buffers count
/// as `boundary`, the rest as `natural`.
#[allow(clippy::float_cmp)]
fn render_steps(
    player: &mut HeadlessPlayer,
    out_channels: usize,
    buffers: usize,
    boundary_buffers: usize,
    prev: &mut [f32],
    check_silence: bool,
) -> (f32, f32, bool) {
    let mut buf = vec![0.0; 512 * out_channels];
    let mut boundary = 0f32;
    let mut natural = 0f32;
    let mut silent = true;
    for i in 0..buffers {
        player.render(&mut buf);
        for f in 0..512 {
            for c in 0..out_channels {
                let s = buf[f * out_channels + c];
                let step = (s - prev[c]).abs();
                if i < boundary_buffers {
                    boundary = boundary.max(step);
                } else {
                    natural = natural.max(step);
                    if check_silence && s != 0.0 {
                        silent = false;
                    }
                }
                prev[c] = s;
            }
        }
    }
    (boundary, natural, silent)
}

/// Check 1: Continuous decode: feeder vs demuxer reference.
fn check_continuous(ctx: &Ctx, feeder: &Feeder) -> bool {
    let demuxer = demuxer_reference(&ctx.path);
    // A demux feeder's stream starts base_offset frames into the
    // raw decode (an isomp4 edit list's priming skip); the Ogg
    // feeder's stream starts at the reference's first frame.
    let (codec_params, _) = probe_params(&ctx.path);
    let ref_skip = if codec_params.codec == CODEC_ID_VORBIS {
        0
    } else {
        feeder.base_offset().max(0) as usize
    };
    let demuxer = &demuxer[ref_skip * ctx.channels..];
    println!(
        "demuxer frames={} (skip {ref_skip}), feeder frames={}",
        demuxer.len() / ctx.channels,
        ctx.feeder_ref.len() / ctx.channels
    );
    let (diffs, max_err) = compare(demuxer, &ctx.feeder_ref);
    let common = demuxer.len().min(ctx.feeder_ref.len());
    println!("continuous: {diffs} differing samples over {common} compared (max err {max_err})");
    // The demuxer overproduces past the final granule (encoder
    // padding in the last packet, untrimmed); the feeder ends at the
    // granule, which is the numbering loop tags use. So the check is:
    // bit-exact over the feeder's whole length, demuxer no shorter.
    if demuxer.len() > ctx.feeder_ref.len() {
        println!(
            "note: demuxer produced {} padding frames past the final granule",
            (demuxer.len() - ctx.feeder_ref.len()) / ctx.channels
        );
    }
    diffs == 0 && demuxer.len() >= ctx.feeder_ref.len()
}

/// Check 2: Random seeks against the feeder's own continuous
/// reference. Returns (failures, worst seek ms).
fn check_seeks(ctx: &Ctx, seeks: usize) -> (usize, f64) {
    let (params, _) = probe_params(&ctx.path);
    let seek_tol = if params.codec == CODEC_ID_AAC {
        1e-4
    } else {
        0.0
    };
    let mut feeder = ctx.open_feeder();
    let mut rng: u64 = 0x1234_5678_9abc_def0;
    let mut next_rand = move || {
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u64::from((rng >> 33) as u32)
    };
    let check_frames = 8192usize;
    let mut failures = 0usize;
    let mut worst_ms = 0f64;
    for n in 0..seeks {
        let total_u = ctx.total as u64;
        let target = if total_u > 0 {
            next_rand() % total_u
        } else {
            0
        };
        let t0 = Instant::now();
        feeder.seek_to(target);
        let seek_ms = t0.elapsed().as_secs_f64() * 1000.0;
        worst_ms = worst_ms.max(seek_ms);
        let want = check_frames.min(ctx.total - target as usize);
        let (start, samples) = feeder.take(want);
        let got_frames = samples.len() / ctx.channels;
        let expect = &ctx.feeder_ref
            [(target as usize * ctx.channels)..((target as usize + got_frames) * ctx.channels)];
        let (d, e) = compare(&samples, expect);
        let ok = e <= seek_tol && start == target && got_frames == want;
        if !ok {
            failures += 1;
        }
        println!(
            "seek #{n}: target={target} start={start} frames={got_frames} diffs={d} max_err={e:.6} seek={seek_ms:.2}ms {}",
            if ok { "OK" } else { "FAIL" }
        );
    }
    (failures, worst_ms)
}

/// Check 3: Producer wrap against the ideal loop pattern.
fn check_wrap(ctx: &Ctx) -> bool {
    let Some((start, end)) = ctx.region_end() else {
        println!("wrap: skipped (no loop region)");
        return true;
    };
    let region_len = (end - start) as usize;
    let mut producer = Producer::new(ctx.open_feeder());
    producer.set_region(Some((start, Some(end))));
    producer.seek(start, 1);
    // Produce a little over two full loops.
    let want_frames = region_len * 2 + region_len / 2;
    let wrapped = collect_producer(&mut producer, ctx.out_channels, want_frames);
    let wrapped_frames = wrapped.len() / ctx.out_channels;
    let (diffs, max_err, first_bad) = compare_ideal(ctx, &wrapped, wrapped_frames, |f| {
        start as usize + (f % region_len)
    });
    println!(
        "wrap: region {start}..{end} (len {region_len}), produced {wrapped_frames} frames, diffs={diffs} max_err={max_err:.6} first_bad={first_bad:?}"
    );
    diffs == 0 && wrapped_frames >= want_frames
}

/// Check 3b: Outro seek: past the region end, play to EOF, wrap to 0,
/// then loop the region.
fn check_outro(ctx: &Ctx) -> bool {
    let Some((start, end)) = ctx.region_end() else {
        println!("outro: skipped (no loop region)");
        return true;
    };
    if end >= ctx.total as u64 {
        println!("outro: skipped (region end at EOF)");
        return true;
    }
    let target = end + (ctx.total as u64 - end) / 2;
    let mut producer = Producer::new(ctx.open_feeder());
    producer.set_region(Some((start, Some(end))));
    producer.seek(target, 1);
    let outro_len = (ctx.total as u64 - target) as usize;
    let want_frames = outro_len + end as usize + (end - start) as usize;
    let played = collect_producer(&mut producer, ctx.out_channels, want_frames);
    let played_frames = played.len() / ctx.out_channels;
    let (diffs, max_err, first_bad) =
        compare_ideal(ctx, &played, played_frames.min(want_frames), |f| {
            if f < outro_len {
                target as usize + f
            } else {
                let q = f - outro_len;
                if q < end as usize {
                    q
                } else {
                    start as usize + (q - end as usize) % (end - start) as usize
                }
            }
        });
    println!(
        "outro: seek to {target} (region {start}..{end}), played {played_frames} frames, diffs={diffs} max_err={max_err:.6} first_bad={first_bad:?}"
    );
    diffs == 0 && played_frames >= want_frames
}

/// Check 3c: No region: the whole file loops.
fn check_whole(ctx: &Ctx) -> bool {
    let mut producer = Producer::new(ctx.open_feeder());
    let want_frames = ctx.total + ctx.total / 2;
    let played = collect_producer(&mut producer, ctx.out_channels, want_frames);
    let played_frames = played.len() / ctx.out_channels;
    let (diffs, _, first_bad) = compare_ideal(ctx, &played, played_frames.min(want_frames), |f| {
        f % ctx.total
    });
    println!(
        "whole: no region, played {played_frames} frames of {} looping, diffs={diffs} first_bad={first_bad:?}",
        ctx.total
    );
    diffs == 0 && played_frames >= want_frames
}

/// Check 4: Rate: first-pass output length at several rates, rendered
/// through the consumer. The producer loops the whole file, so
/// the pass ends when the playhead wraps back to the start.
/// Long files are measured over their last stretch only (a seek
/// to near the end), to bound the rendering work.
fn check_rate(ctx: &Ctx, resampling: Resampling) -> bool {
    let mut ok_all = true;
    for r in [0.5f64, 1.5, 2.0] {
        let mut player = ctx.open_player(ctx.sample_rate, r, resampling);
        let start_at = if ctx.total > 2_000_000 {
            ctx.total - 882_000
        } else {
            0
        };
        if start_at > 0 {
            player.seek_to_frames(start_at as u64);
        }
        let mut buf = vec![0.0; 512 * ctx.out_channels];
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
        let expected = (ctx.total - start_at) as f64 / r;
        let (err, ok) = match pass_frames {
            Some(pass) => {
                let err = pass - expected;
                (err, err.abs() <= 2048.0 + expected * 0.001)
            }
            None => (f64::NAN, false),
        };
        ok_all &= ok;
        println!(
            "rate {r} ({}): first pass {:.0} frames, expected {expected:.0}, err {err:+.0} {}",
            resampling.as_str(),
            pass_frames.unwrap_or(f64::NAN),
            if ok { "OK" } else { "FAIL" }
        );
    }
    ok_all
}

/// Check 4b: Playhead loop progression at rate 1.5 (splice mapping):
/// the playhead climbs the region, wraps to its start, and the
/// output length of each pass matches the region length / rate.
fn check_wrap_rate(ctx: &Ctx, resampling: Resampling) -> bool {
    let Some((start, end)) = ctx.region_end() else {
        return true;
    };
    let region_len = (end - start) as f64;
    let mut player = ctx.open_player(ctx.sample_rate, 1.5, resampling);
    player.set_region(Some((start, Some(end))));
    player.seek_to_frames(start);
    let mut buf = vec![0.0; 512 * ctx.out_channels];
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
        "wrap@1.5x ({}): wraps={wraps} max playhead={max_playhead} (region end {end}), drop landing max={drop_landing_max} (start {start}), pass err max={pass_err_max:.0}",
        resampling.as_str()
    );
    wraps >= 3
        && max_playhead <= end + 64
        && drop_landing_max <= start + 2048
        && pass_err_max <= 2048.0
}

/// Check 4c: Outro playhead progression at rate 1.5: the playhead runs
/// to EOF, wraps to 0, then follows the region.
fn check_outro_rate(ctx: &Ctx, resampling: Resampling) -> bool {
    let Some((start, end)) = ctx.region_end() else {
        return true;
    };
    if end >= ctx.total as u64 {
        println!("outro@1.5x: skipped (region end at EOF)");
        return true;
    }
    let target = end + (ctx.total as u64 - end) / 2;
    let mut player = ctx.open_player(ctx.sample_rate, 1.5, resampling);
    player.set_region(Some((start, Some(end))));
    player.seek_to_frames(target);
    let mut buf = vec![0.0; 512 * ctx.out_channels];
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
        "outro@1.5x ({}): eof_wraps={eof_wraps} region_wraps={region_wraps} max playhead={max_playhead} (total {}), eof landing max={eof_landing_max}, region landing max={region_landing_max} (start {start}), region max={region_max} (end {end})",
        resampling.as_str(),
        ctx.total
    );
    eof_wraps >= 1
        && region_wraps >= 2
        && max_playhead <= ctx.total as u64 + 64
        && max_playhead + 4096 >= ctx.total as u64
        && eof_landing_max <= 2048
        && region_landing_max <= start + 2048
        && region_max <= end + 64
}

/// Check 5: Impulse alignment after a seek, per rate/device pair,
/// rendered through the consumer.
fn check_impulse(ctx: &Ctx, impulse_at: Option<u64>) -> bool {
    let Some(impulse_frame) = impulse_at else {
        return true;
    };
    let mut ok_all = true;
    for (r, dev) in [
        (0.5f64, ctx.sample_rate),
        (1.5, ctx.sample_rate),
        (1.0, 48_000u32),
    ] {
        let mut player = ctx.open_player(dev, r, Resampling::Linear);
        player.seek_to_frames(impulse_frame - 1000);
        let mut buf = vec![0.0; 512 * ctx.out_channels];
        let mut best_idx = 0usize;
        let mut best_val = 0f32;
        let mut idx = 0usize;
        'scan: while idx <= 300_000 {
            player.render(&mut buf);
            for f in 0..512 {
                let v = buf[f * ctx.out_channels].abs();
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
        let step = f64::from(ctx.sample_rate) * r / f64::from(dev);
        let expected = 1000.0 / step;
        let err = best_idx as f64 - expected;
        let ok = err.abs() <= 4.0;
        ok_all &= ok;
        println!(
            "impulse rate={r} device={dev}: peak at output {best_idx} ({best_val:.3}), expected {expected:.1}, err {err:+.1} {}",
            if ok { "OK" } else { "FAIL" }
        );
    }
    ok_all
}

/// Check 6: Live rate change mid-stream: start in the bypass (rate
/// 1.0), switch to 1.5 while playing, then back to 1.0 (which
/// stays on the resampler until the next seek). The playhead
/// must advance monotonically throughout — no jump, drop or
/// repeat — at the old step before each switch and the new step
/// after it settles, and the output must stay finite.
fn check_live_rate(ctx: &Ctx) -> bool {
    let mut player = ctx.open_player(ctx.sample_rate, 1.0, Resampling::Linear);
    let mut buf = vec![0.0; 512 * ctx.out_channels];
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
                playhead + ctx.total as u64 - prev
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
    finite && close(step1, 512.0) && close(step2, 768.0) && close(step3, 512.0)
}

/// Check 7: Seek step: the largest sample-to-sample jump across a
/// mid-stream seek, against the signal's own largest slope.
/// The seek fade should keep the boundary step at about the
/// natural slope.
fn check_seek_step(ctx: &Ctx) -> bool {
    let mut player = ctx.open_player(ctx.sample_rate, 1.0, Resampling::Linear);
    let mut prev = vec![0.0f32; ctx.out_channels];
    let (_, natural, _) = render_steps(&mut player, ctx.out_channels, 100, 0, &mut prev, false);
    player.seek_to_frames(ctx.total as u64 / 2);
    let (boundary, _, _) = render_steps(&mut player, ctx.out_channels, 100, 100, &mut prev, false);
    println!("seek step: natural slope {natural:.4}, boundary max {boundary:.4}");
    boundary <= natural * 2.0
}

/// Check 8: Start step: the step from silence into a fresh player's
/// first samples, against the signal's own largest slope. The
/// output before playback is digital silence, so the first
/// emitted sample is itself a step; a track that starts loud
/// shows up here. Checked in bypass and resampled (48 kHz
/// device) modes.
fn check_start_step(ctx: &Ctx) -> bool {
    let run = |device_rate: u32| -> (f32, f32) {
        let mut player = ctx.open_player(device_rate, 1.0, Resampling::Linear);
        let mut prev = vec![0.0f32; ctx.out_channels];
        let (start, natural, _) =
            render_steps(&mut player, ctx.out_channels, 100, 1, &mut prev, false);
        (start, natural)
    };
    let (start_b, natural_b) = run(ctx.sample_rate);
    let (start_r, natural_r) = run(48_000);
    println!(
        "start step: bypass first {start_b:.4} (natural {natural_b:.4}), resample first {start_r:.4} (natural {natural_r:.4})"
    );
    start_b <= natural_b * 2.0 && start_r <= natural_r * 2.0
}

/// Check 9: Pause/resume step: the largest sample-to-sample jump
/// across a pause and the following resume, against the
/// signal's own largest slope plus one fade step (a fade of a
/// full-scale sample moves by `1/fade_len` per frame). The
/// transport fade should keep both boundaries within that,
/// and the output while paused must be silent.
fn check_pause_step(ctx: &Ctx) -> bool {
    let mut player = ctx.open_player(ctx.sample_rate, 1.0, Resampling::Linear);
    let mut prev = vec![0.0f32; ctx.out_channels];
    let (_, natural, _) = render_steps(&mut player, ctx.out_channels, 100, 0, &mut prev, false);
    // Only the first two buffers after each transition are
    // the boundary; later steps are the signal's own content
    // (an impulse in the file must not count as a click).
    player.pause();
    let (pause_boundary, _, silent) =
        render_steps(&mut player, ctx.out_channels, 100, 2, &mut prev, true);
    player.play();
    let (resume_boundary, _, _) =
        render_steps(&mut player, ctx.out_channels, 100, 2, &mut prev, false);
    let boundary = pause_boundary.max(resume_boundary);
    let fade_step = 1000.0 / (ctx.sample_rate as f32 * 5.0);
    println!(
        "pause step: natural slope {natural:.4}, boundary max {boundary:.4}, silent while paused {silent}"
    );
    boundary <= natural * 2.0 + fade_step && silent
}

struct Args {
    file: PathBuf,
    seeks: usize,
    loop_start: Option<u64>,
    loop_length: Option<u64>,
    impulse_at: Option<u64>,
}

fn parse_args() -> Args {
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
    Args {
        file: file.expect("usage: verify <file> [options]"),
        seeks,
        loop_start,
        loop_length,
        impulse_at,
    }
}

fn main() {
    let args = parse_args();
    let path = args.file;
    let info = probe_file(&path).expect("probe_file");
    let channels = info.channels.max(1);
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
    let out_channels = if channels == 1 { 2 } else { channels };
    let out_ref: Vec<f32> = if channels == 1 {
        feeder_ref.iter().flat_map(|s| [*s, *s]).collect()
    } else {
        feeder_ref.clone()
    };
    let region = match (args.loop_start, args.loop_length) {
        (Some(s), Some(l)) => Some((s, Some(s + l))),
        _ => info.loop_start.map(|s| (s, info.loop_end)),
    };
    let ctx = Ctx {
        path,
        sample_rate: info.sample_rate,
        channels,
        out_channels,
        total,
        region,
        feeder_ref,
        out_ref,
    };

    let continuous_ok = check_continuous(&ctx, &feeder);
    let (seek_failures, worst_ms) = check_seeks(&ctx, args.seeks);
    let results: [(&str, bool); 15] = [
        ("continuous", continuous_ok),
        ("wrap", check_wrap(&ctx)),
        ("outro", check_outro(&ctx)),
        ("whole", check_whole(&ctx)),
        ("rate", check_rate(&ctx, Resampling::Linear)),
        ("rate-sinc", check_rate(&ctx, Resampling::Sinc)),
        ("wrap-rate", check_wrap_rate(&ctx, Resampling::Linear)),
        ("wrap-rate-sinc", check_wrap_rate(&ctx, Resampling::Sinc)),
        ("outro-rate", check_outro_rate(&ctx, Resampling::Linear)),
        ("outro-rate-sinc", check_outro_rate(&ctx, Resampling::Sinc)),
        ("impulse", check_impulse(&ctx, args.impulse_at)),
        ("live", check_live_rate(&ctx)),
        ("seekstep", check_seek_step(&ctx)),
        ("startstep", check_start_step(&ctx)),
        ("pausestep", check_pause_step(&ctx)),
    ];
    let summary = results
        .iter()
        .map(|(name, ok)| format!("{name}={}", if *ok { "OK" } else { "FAIL" }))
        .collect::<Vec<_>>()
        .join(" ");
    println!(
        "SUMMARY: {summary} seeks={seek_failures}/{} failed (worst seek {worst_ms:.2}ms)",
        args.seeks
    );
    if seek_failures > 0 || results.iter().any(|(_, ok)| !ok) {
        process::exit(1);
    }
}
