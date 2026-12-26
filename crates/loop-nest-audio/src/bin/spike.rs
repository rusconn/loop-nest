//! Audio engine CLI (development harness): load a file, play it (with its loop
//! region), and print position / state / peak RSS every 500 ms.
//!
//! Usage:
//!   spike <file> [--seconds N] [--pause-test] [--rate F]
//!                [--loop-start SAMPLES] [--loop-length SAMPLES]
//!                [--seek-test]
//!
//! --pause-test also exercises rate changes (1.5x at 14 s, 0.75x at
//! 20 s, back to 1.0x at 26 s). --seek-test instead seeks to a
//! fixed list of positions every 3 s.

use std::{
    env,
    path::PathBuf,
    process, thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::mem;

use loop_nest_audio::{Engine, probe_file};
use loop_nest_core::Resampling;

struct Args {
    file: PathBuf,
    seconds: u64,
    pause_test: bool,
    rate: f64,
    loop_start: Option<u64>,
    loop_length: Option<u64>,
    seek_test: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut file: Option<PathBuf> = None;
    let mut seconds = 30u64;
    let mut pause_test = false;
    let mut rate = 1.0f64;
    let mut loop_start = None;
    let mut loop_length = None;
    let mut seek_test = false;

    let argv: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--seconds" => {
                i += 1;
                seconds = argv
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .ok_or("--seconds needs a value")?;
            }
            "--pause-test" => pause_test = true,
            "--rate" => {
                i += 1;
                rate = argv
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .ok_or("--rate needs a value")?;
            }
            "--loop-start" => {
                i += 1;
                loop_start = Some(
                    argv.get(i)
                        .and_then(|v| v.parse().ok())
                        .ok_or("--loop-start needs a value")?,
                );
            }
            "--seek-test" => seek_test = true,
            "--loop-length" => {
                i += 1;
                loop_length = Some(
                    argv.get(i)
                        .and_then(|v| v.parse().ok())
                        .ok_or("--loop-length needs a value")?,
                );
            }
            other if !other.starts_with("--") && file.is_none() => {
                file = Some(PathBuf::from(other));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    Ok(Args {
        file: file.ok_or("usage: spike <file> [options]")?,
        seconds,
        pause_test,
        rate,
        loop_start,
        loop_length,
        seek_test,
    })
}

#[cfg(unix)]
fn peak_rss_mib() -> f64 {
    let mut usage: libc::rusage = unsafe { mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) };
    let raw = usage.ru_maxrss as f64;
    if cfg!(target_os = "macos") {
        raw / (1024.0 * 1024.0) // bytes
    } else {
        raw / 1024.0 // KiB
    }
}

#[cfg(not(unix))]
fn peak_rss_mib() -> f64 {
    0.0 // not measured on this platform
}

// CLI entry point: a single linear script.
#[allow(clippy::too_many_lines)]
fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            process::exit(2);
        }
    };

    let info = match probe_file(&args.file) {
        Ok(info) => info,
        Err(e) => {
            eprintln!("{e}");
            process::exit(1);
        }
    };
    let region = match (args.loop_start, args.loop_length) {
        (Some(start), Some(length)) => Some((start, Some(start + length))),
        _ => info.loop_start.map(|start| (start, info.loop_end)),
    };
    println!(
        "file: {} ({:.2}s, {} Hz, {} ch)",
        args.file.display(),
        info.duration_secs,
        info.sample_rate,
        info.channels
    );
    match region {
        Some((start, end)) => println!("loop region: {start}..{end:?} (samples)"),
        None => println!("loop region: none (whole-file stop at end)"),
    }
    if info.sample_rate == 0 {
        eprintln!("unknown sample rate");
        process::exit(1);
    }

    let started = Instant::now();
    let player = match Engine::new(Resampling::default()).and_then(|engine| {
        engine
            .load_and_play(&args.file, region, args.rate, 1.0)
            .map(|()| engine)
    }) {
        Ok(player) => player,
        Err(e) => {
            eprintln!("{e}");
            process::exit(1);
        }
    };
    println!(
        "loaded in {:.3}s (device rate {} Hz, playback rate {})",
        started.elapsed().as_secs_f64(),
        player.device_sample_rate(),
        player.rate()
    );

    let total = Duration::from_secs(args.seconds);
    let tick = Duration::from_millis(500);
    let pause_test = args.pause_test && !args.seek_test;
    let mut pause_at = pause_test.then(|| Duration::from_secs(5));
    let mut resume_at = pause_test.then(|| Duration::from_secs(10));
    let mut seek_at = pause_test.then(|| Duration::from_secs(12));
    let seek_positions: [f64; 6] = [30.0, 5.0, 45.0, 12.0, 50.0, 2.0];
    let mut seek_test_at = args.seek_test.then(|| Duration::from_secs(3));
    let mut seek_test_idx = 0usize;
    let mut rate_events: Vec<(Duration, f64)> = if pause_test {
        vec![
            (Duration::from_secs(14), 1.5),
            (Duration::from_secs(20), 0.75),
            (Duration::from_secs(26), 1.0),
        ]
    } else {
        Vec::new()
    };

    while started.elapsed() < total {
        let elapsed = started.elapsed();
        if pause_at.is_some_and(|t| elapsed >= t) {
            pause_at = None;
            println!("[{:.1}s] pause()", elapsed.as_secs_f64());
            player.pause();
            println!("  position right after pause: {:.3}s", player.position());
        }
        if resume_at.is_some_and(|t| elapsed >= t) {
            resume_at = None;
            println!("[{:.1}s] play()", elapsed.as_secs_f64());
            player.play();
        }
        if seek_at.is_some_and(|t| elapsed >= t) {
            seek_at = None;
            println!("[{:.1}s] seek_to(2.0) while playing", elapsed.as_secs_f64());
            player.seek_to(2.0);
            println!("  position right after seek: {:.3}s", player.position());
        }
        if let Some(&(when, rate)) = rate_events.first()
            && elapsed >= when
        {
            rate_events.remove(0);
            println!(
                "[{:.1}s] set_rate({rate}) at position {:.3}s",
                elapsed.as_secs_f64(),
                player.position()
            );
            player.set_rate(rate);
            println!("  position right after: {:.3}s", player.position());
        }
        if seek_test_at.is_some_and(|t| elapsed >= t) {
            seek_test_at = Some(elapsed + Duration::from_secs(3));
            let pos = seek_positions[seek_test_idx % seek_positions.len()];
            seek_test_idx += 1;
            let pos = pos.min((info.duration_secs - 1.0).max(0.0));
            println!("[{:.1}s] seek_to({pos})", elapsed.as_secs_f64());
            player.seek_to(pos);
        }
        println!(
            "[{:5.1}s] state={:?} pos={:7.3}s rate={} peak RSS={:.1} MiB",
            elapsed.as_secs_f64(),
            player.state(),
            player.position(),
            player.rate(),
            peak_rss_mib()
        );
        thread::sleep(tick);
    }
}
