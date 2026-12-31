//! Library search: a query is split into terms on whitespace,
//! and a track matches when every term appears in at least one of
//! its title, artist, album, file name, or the names of the two
//! folders above it (so a folder used as a playlist can be
//! searched by name, without the whole path matching). Both sides are
//! normalized the same way (see `normalize`), so the match is
//! insensitive to case, ASCII width and the kana script.

use std::{borrow::Cow, path::Path};

use loop_nest_core::Track;

// The half-width katakana block U+FF66..=U+FF9D and the
// full-width characters they widen to, in order.
const HALFWIDTH: &str = "ｦｧｨｩｪｫｬｭｮｯｰｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝ";
const FULLWIDTH: &str = "ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン";
// Katakana that take a dakuten (voiced form one code point up)
// or a handakuten (two code points up, the H row only).
const DAKUTEN: &str = "ウカキクケコサシスセソタチツテトハヒフヘホ";
const HANDAKUTEN: &str = "ハヒフヘホ";

/// Fill `out` with the indices of the tracks matching `query`,
/// in library order, reusing its capacity. An empty query
/// matches every track.
pub fn filter_into(tracks: &[Track], query: &str, out: &mut Vec<usize>) {
    let terms = terms(query);
    out.clear();
    if terms.is_empty() {
        out.extend(0..tracks.len());
        return;
    }
    // The normalized fields, reused across tracks so filtering
    // allocates nothing per track once they have grown.
    let mut fields: [String; 6] = Default::default();
    for (index, track) in tracks.iter().enumerate() {
        if matches(track, &terms, &mut fields) {
            out.push(index);
        }
    }
}

/// Whether the query has any term, i.e. a filter is in effect.
#[must_use]
pub fn is_active(query: &str) -> bool {
    query.chars().any(|c| !c.is_whitespace())
}

fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(normalize).collect()
}

fn folder_name(path: Option<&Path>) -> Cow<'_, str> {
    path.and_then(Path::file_name)
        .map_or(Cow::Borrowed(""), |name| name.to_string_lossy())
}

fn matches(track: &Track, terms: &[String], fields: &mut [String; 6]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let parent = track.path.parent();
    let grandparent = parent.and_then(Path::parent);
    let raw: [Cow<'_, str>; 6] = [
        Cow::Borrowed(track.metadata.title.as_deref().unwrap_or_default()),
        Cow::Borrowed(track.metadata.artist.as_deref().unwrap_or_default()),
        Cow::Borrowed(track.metadata.album.as_deref().unwrap_or_default()),
        track
            .path
            .file_name()
            .map_or(Cow::Borrowed(""), |name| name.to_string_lossy()),
        folder_name(parent),
        folder_name(grandparent),
    ];
    for (field, raw) in fields.iter_mut().zip(&raw) {
        normalize_into(field, raw);
    }
    terms
        .iter()
        .all(|term| fields.iter().any(|field| field.contains(term.as_str())))
}

/// Fold a string for comparison: full-width ASCII becomes ASCII,
/// half-width katakana becomes full-width (combining a following
/// dakuten or handakuten mark), katakana becomes hiragana, and
/// everything is lowercased. Kanji variants, the long-vowel mark
/// and small kana are deliberately left as they are.
fn normalize(text: &str) -> String {
    let mut out = String::new();
    normalize_into(&mut out, text);
    out
}

fn normalize_into(out: &mut String, text: &str) {
    out.clear();
    if out.capacity() < text.len() {
        out.reserve(text.len());
    }
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if ('\u{ff01}'..='\u{ff5e}').contains(&c) {
            push_folded(out, char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c));
        } else if ('\u{ff66}'..='\u{ff9d}').contains(&c) {
            let mut wide = widen(c);
            match chars.peek() {
                Some('\u{ff9e}') if DAKUTEN.contains(wide) => {
                    chars.next();
                    wide = char::from_u32(u32::from(wide) + 1).unwrap_or(wide);
                }
                Some('\u{ff9f}') if HANDAKUTEN.contains(wide) => {
                    chars.next();
                    wide = char::from_u32(u32::from(wide) + 2).unwrap_or(wide);
                }
                _ => {}
            }
            push_folded(out, wide);
        } else {
            push_folded(out, c);
        }
    }
}

fn widen(halfwidth: char) -> char {
    let index = HALFWIDTH.chars().position(|c| c == halfwidth);
    index
        .and_then(|index| FULLWIDTH.chars().nth(index))
        .unwrap_or(halfwidth)
}

/// Append a character folded to hiragana (when katakana) and
/// lowercased.
fn push_folded(out: &mut String, c: char) {
    let c = if ('\u{30a1}'..='\u{30f6}').contains(&c) {
        char::from_u32(u32::from(c) - 0x60).unwrap_or(c)
    } else {
        c
    };
    out.extend(c.to_lowercase());
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use loop_nest_core::TrackMetadata;

    use super::*;

    fn filter_indices(tracks: &[Track], query: &str) -> Vec<usize> {
        let mut out = Vec::new();
        filter_into(tracks, query, &mut out);
        out
    }

    fn track(title: &str, artist: &str, album: &str, file: &str) -> Track {
        Track {
            path: PathBuf::from("/music").join(file),
            id: "0123456789abcdef".to_owned(),
            metadata: TrackMetadata {
                title: Some(title.to_owned()),
                artist: Some(artist.to_owned()),
                album: Some(album.to_owned()),
            },
            samples: 44_100,
            sample_rate: 44_100,
            loop_region: None,
        }
    }

    #[test]
    fn normalize_folds_width_case_and_kana() {
        assert_eq!(normalize("ＡＢＣ１２３"), "abc123");
        assert_eq!(normalize("Dragon"), "dragon");
        assert_eq!(normalize("ドラゴン"), "どらごん");
        assert_eq!(normalize("ﾄﾞﾗｺﾞﾝ"), "どらごん");
        assert_eq!(normalize("ﾊﾟｰﾃｨｰ"), "ぱーてぃー");
        // Left alone by design: kanji and the long-vowel mark.
        assert_eq!(normalize("高音"), "高音");
        assert_eq!(normalize("ー"), "ー");
    }

    #[test]
    fn terms_split_on_any_whitespace() {
        // A full-width space separates terms too.
        assert_eq!(terms("dragon　quest"), ["dragon", "quest"]);
        assert_eq!(terms("  "), Vec::<String>::new());
        assert!(!is_active(""));
        assert!(is_active(" x "));
    }

    #[test]
    fn every_term_must_hit_some_field() {
        let tracks = vec![
            track(
                "ドラゴンクエスト・マーチ",
                "Sugiyama",
                "DQ Symphonic",
                "01 march.ogg",
            ),
            track("Dragon Ball Theme", "Kageyama", "", "db.mp3"),
            track("Castle Town", "Sugiyama", "DQ Town Themes", "castle.flac"),
        ];
        // One term, in a title here and a file name there.
        assert_eq!(filter_indices(&tracks, "dragon"), [1]);
        assert_eq!(filter_indices(&tracks, "march"), [0]);
        // AND across fields: artist + album, artist + title word.
        assert_eq!(filter_indices(&tracks, "sugiyama symphonic"), [0]);
        assert_eq!(filter_indices(&tracks, "sugiyama castle"), [2]);
        // The kana script does not matter, either way around.
        assert_eq!(filter_indices(&tracks, "どらごん"), [0]);
        assert_eq!(filter_indices(&tracks, "ドラゴン"), [0]);
        // No hit, and the empty query matches all.
        assert_eq!(filter_indices(&tracks, "zelda"), Vec::<usize>::new());
        assert_eq!(filter_indices(&tracks, ""), [0, 1, 2]);
    }

    #[test]
    fn folder_names_are_searchable_two_levels_up() {
        let mut village = track("Village", "", "", "00_village.ogg");
        village.path = PathBuf::from("/Users/Shared/musics/alchemist/00_village.ogg");
        let mut boss = track("Boss", "", "", "boss.ogg");
        boss.path = PathBuf::from("/Users/Shared/musics/alm/boss.ogg");
        let tracks = vec![village, boss];
        // The playlist folder, and folder + title together.
        assert_eq!(filter_indices(&tracks, "alchemist"), [0]);
        assert_eq!(filter_indices(&tracks, "alm boss"), [1]);
        // The folder above the playlist folder also matches...
        assert_eq!(filter_indices(&tracks, "musics"), [0, 1]);
        // ...but nothing higher up the path does.
        assert_eq!(filter_indices(&tracks, "shared"), Vec::<usize>::new());
        assert_eq!(filter_indices(&tracks, "users"), Vec::<usize>::new());
    }

    #[test]
    fn filter_into_reuses_the_output_buffer() {
        let tracks = vec![
            track("Dragon Ball Theme", "Kageyama", "", "db.mp3"),
            track("Castle Town", "Sugiyama", "", "castle.flac"),
        ];
        let mut out = Vec::new();
        filter_into(&tracks, "", &mut out);
        assert_eq!(out, [0, 1]);
        let ptr = out.as_ptr();
        filter_into(&tracks, "dragon", &mut out);
        assert_eq!(out, [0]);
        assert_eq!(out.as_ptr(), ptr);
    }
}
