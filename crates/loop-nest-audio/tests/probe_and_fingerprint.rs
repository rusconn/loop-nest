//! Integration tests for probing and fingerprinting, against
//! small generated fixtures.
//!
//! `tiny.ogg` and `tiny-retagged.ogg` encode the same audio with
//! the same encoder settings; they differ only in metadata
//! (title, and a comment instead of the loop tags and other
//! fields). Their fingerprints must therefore be equal, while
//! their probed metadata differs.

use std::path::PathBuf;

use loop_nest_audio::{fingerprint, probe_file};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn probe_reads_metadata_and_loop_tags() {
    let info = probe_file(&fixture("tiny.ogg")).expect("probe tiny.ogg");
    assert_eq!(info.title.as_deref(), Some("Tiny Title"));
    assert_eq!(info.artist.as_deref(), Some("Tiny Artist"));
    assert_eq!(info.album.as_deref(), Some("Tiny Album"));
    assert_eq!(info.loop_start, Some(22_050));
    assert_eq!(info.loop_end, Some(44_100));
    assert_eq!(info.sample_rate, 44_100);
    assert_eq!(info.channels, 1);
    assert!((info.duration_secs - 1.0).abs() < 0.05);
}

#[test]
fn fingerprint_ignores_metadata() {
    let a = fingerprint(&fixture("tiny.ogg")).expect("fingerprint tiny.ogg");
    let b = fingerprint(&fixture("tiny-retagged.ogg")).expect("fingerprint retagged");
    assert_eq!(a.len(), 16);
    assert!(
        a.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(a, b, "retitling must not change the fingerprint");
}

#[test]
fn fingerprint_is_stable_across_calls() {
    let path = fixture("tiny.ogg");
    assert_eq!(fingerprint(&path).unwrap(), fingerprint(&path).unwrap());
}

#[test]
fn fingerprint_rejects_non_ogg() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    assert!(fingerprint(&path).is_err());
}
