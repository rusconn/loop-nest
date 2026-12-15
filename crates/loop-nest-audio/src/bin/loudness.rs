//! Loudness survey harness: measure every audio file under the
//! given paths and print integrated LUFS (whole track and loop
//! region), sample peak, and measurement time, plus distribution
//! statistics. Used to decide the normalization target and cost.
//!
//! Usage: loudness <file-or-dir>...

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

use loop_nest_audio::measure_loudness;

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)
            .map_or_default(|dir| dir.flatten().map(|entry| entry.path()).collect());
        entries.sort();
        for entry in entries {
            collect(&entry, out);
        }
    } else if path.extension().is_some_and(|ext| {
        ["ogg", "mp3", "wav", "m4a", "flac"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    }) {
        out.push(path.to_path_buf());
    }
}

fn stats(label: &str, values: &mut [f64]) {
    if values.is_empty() {
        return;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let percentile = |p: f64| values[((n - 1) as f64 * p) as usize];
    println!(
        "{label}: n={n} min={:.2} p25={:.2} median={:.2} p75={:.2} max={:.2}",
        values[0],
        percentile(0.25),
        percentile(0.5),
        percentile(0.75),
        values[n - 1],
    );
}

fn main() {
    let mut files = Vec::new();
    for arg in env::args().skip(1) {
        collect(Path::new(&arg), &mut files);
    }
    if files.is_empty() {
        eprintln!("usage: loudness <file-or-dir>...");
        std::process::exit(2);
    }

    let mut whole = Vec::new();
    let mut loop_region = Vec::new();
    let mut total_ms = 0.0;
    println!("file\twhole_lufs\tloop_lufs\tpeak_dbfs\tms");
    for file in &files {
        let started = Instant::now();
        match measure_loudness(file) {
            Ok(loudness) => {
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                total_ms += ms;
                whole.push(loudness.integrated_lufs);
                if let Some(lufs) = loudness.loop_lufs {
                    loop_region.push(lufs);
                }
                println!(
                    "{}\t{:.2}\t{}\t{:.2}\t{:.1}",
                    file.display(),
                    loudness.integrated_lufs,
                    loudness
                        .loop_lufs
                        .map_or_else(|| "-".to_string(), |lufs| format!("{lufs:.2}")),
                    loudness.peak_dbfs,
                    ms,
                );
            }
            Err(error) => eprintln!("{}: {error}", file.display()),
        }
    }
    println!("total: {} files, {:.1} ms", whole.len(), total_ms);
    stats("whole", &mut whole);
    stats("loop", &mut loop_region);
}
