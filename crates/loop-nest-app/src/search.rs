//! Library search: a query is split into terms on whitespace,
//! and a track matches when every term appears in at least one of
//! its title, artist, album, file name, or the names of the two
//! folders above it (so a folder used as a playlist can be
//! searched by name, without the whole path matching). Both sides are
//! normalized the same way (see `normalize`), so the match is
//! insensitive to case, ASCII width and the kana script.

use loop_nest_core::Track;

// The half-width katakana block U+FF66..=U+FF9D and the
// full-width characters they widen to, in order.
const HALFWIDTH: &str = "ｦｧｨｩｪｫｬｭｮｯｰｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝ";
const FULLWIDTH: &str = "ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン";
// Katakana that take a dakuten (voiced form one code point up)
// or a handakuten (two code points up, the H row only).
const DAKUTEN: &str = "ウカキクケコサシスセソタチツテトハヒフヘホ";
const HANDAKUTEN: &str = "ハヒフヘホ";

/// The indices of the tracks matching `query`, in library order.
/// An empty query matches every track.
#[must_use]
pub fn filter_indices(tracks: &[Track], query: &str) -> Vec<usize> {
    let terms = terms(query);
    tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| matches(track, &terms))
        .map(|(index, _)| index)
        .collect()
}

/// Whether the query has any term, i.e. a filter is in effect.
#[must_use]
pub fn is_active(query: &str) -> bool {
    !terms(query).is_empty()
}

fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(normalize).collect()
}

fn matches(track: &Track, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let parent = track.path.parent();
    let grandparent = parent.and_then(std::path::Path::parent);
    let folder_name = |path: Option<&std::path::Path>| {
        path.and_then(std::path::Path::file_name)
            .map_or_default(|name| name.to_string_lossy().into_owned())
    };
    let fields = [
        track.metadata.title.clone().unwrap_or_default(),
        track.metadata.artist.clone().unwrap_or_default(),
        track.metadata.album.clone().unwrap_or_default(),
        track
            .path
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned()),
        folder_name(parent),
        folder_name(grandparent),
    ];
    let fields: Vec<String> = fields.iter().map(|field| normalize(field)).collect();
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
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if ('\u{ff01}'..='\u{ff5e}').contains(&c) {
            push_folded(&mut out, char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c));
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
            push_folded(&mut out, wide);
        } else {
            push_folded(&mut out, c);
        }
    }
    out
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
            channels: 2,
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
}
