//! Cocoa-style text-field key bindings for the search field.

/// The outcome of one Cocoa-style edit key in the search field:
/// the new text when it changed, and the selection to restore
/// (anchor and cursor as UTF-8 byte offsets).
pub(crate) struct KeyEdit {
    pub(crate) text: Option<String>,
    pub(crate) anchor: usize,
    pub(crate) cursor: usize,
}

/// Apply one of the macOS text-field key bindings (Ctrl-A/B/D/
/// E/F/H/K/T/W/Y) to the search field's text and selection.
/// `kill` is the field's kill buffer, shared across calls: ^K
/// stores into it and ^Y inserts from it. Returns `None` for a
/// key that is not a binding. With `shift`, the movement keys
/// extend the selection instead of collapsing it.
pub(crate) fn cocoa_key_edit(
    text: &str,
    anchor: usize,
    cursor: usize,
    key: &str,
    shift: bool,
    kill: &mut String,
) -> Option<KeyEdit> {
    let anchor = snap(text, anchor);
    let cursor = snap(text, cursor);
    let (start, end) = (anchor.min(cursor), anchor.max(cursor));
    let plain = |text: Option<String>, cursor: usize| KeyEdit {
        text,
        anchor: cursor,
        cursor,
    };
    let edit = match key.to_ascii_lowercase().as_str() {
        "a" => KeyEdit {
            text: None,
            anchor: if shift { anchor } else { 0 },
            cursor: 0,
        },
        "e" => KeyEdit {
            text: None,
            anchor: if shift { anchor } else { text.len() },
            cursor: text.len(),
        },
        "b" => {
            let cursor = if shift || start == end {
                prev_boundary(text, cursor)
            } else {
                start
            };
            KeyEdit {
                text: None,
                anchor: if shift { anchor } else { cursor },
                cursor,
            }
        }
        "f" => {
            let cursor = if shift || start == end {
                next_boundary(text, cursor)
            } else {
                end
            };
            KeyEdit {
                text: None,
                anchor: if shift { anchor } else { cursor },
                cursor,
            }
        }
        "h" => {
            if start != end {
                plain(Some(replace(text, start, end, "")), start)
            } else if cursor > 0 {
                let from = prev_boundary(text, cursor);
                plain(Some(replace(text, from, cursor, "")), from)
            } else {
                plain(None, cursor)
            }
        }
        "d" => {
            if start != end {
                plain(Some(replace(text, start, end, "")), start)
            } else if cursor < text.len() {
                let to = next_boundary(text, cursor);
                plain(Some(replace(text, cursor, to, "")), cursor)
            } else {
                plain(None, cursor)
            }
        }
        "k" => {
            if start != end {
                text[start..end].clone_into(kill);
                plain(Some(replace(text, start, end, "")), start)
            } else if cursor < text.len() {
                text[cursor..].clone_into(kill);
                plain(Some(replace(text, cursor, text.len(), "")), cursor)
            } else {
                plain(None, cursor)
            }
        }
        "y" => {
            if kill.is_empty() {
                plain(None, cursor)
            } else {
                let at = start + kill.len();
                plain(Some(replace(text, start, end, kill)), at)
            }
        }
        "w" => {
            if start != end {
                plain(Some(replace(text, start, end, "")), start)
            } else if cursor > 0 {
                let from = word_start(text, cursor);
                plain(Some(replace(text, from, cursor, "")), from)
            } else {
                plain(None, cursor)
            }
        }
        "t" => transpose(text, cursor),
        _ => return None,
    };
    Some(edit)
}

/// Clamp an offset into the text and down to a char boundary.
fn snap(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn prev_boundary(text: &str, offset: usize) -> usize {
    text[..offset]
        .chars()
        .next_back()
        .map_or(0, |c| offset - c.len_utf8())
}

fn next_boundary(text: &str, offset: usize) -> usize {
    text[offset..]
        .chars()
        .next()
        .map_or(offset, |c| offset + c.len_utf8())
}

fn replace(text: &str, start: usize, end: usize, with: &str) -> String {
    let mut out = String::with_capacity(text.len() - (end - start) + with.len());
    out.push_str(&text[..start]);
    out.push_str(with);
    out.push_str(&text[end..]);
    out
}

/// The start of the word ending at `offset`: whitespace directly
/// before it is skipped first, then the word itself.
fn word_start(text: &str, offset: usize) -> usize {
    let mut start = offset;
    while start > 0 {
        let c = text[..start].chars().next_back().unwrap_or_default();
        if !c.is_whitespace() {
            break;
        }
        start -= c.len_utf8();
    }
    while start > 0 {
        let c = text[..start].chars().next_back().unwrap_or_default();
        if c.is_whitespace() {
            break;
        }
        start -= c.len_utf8();
    }
    start
}

/// Swap the characters around the cursor (at the end of the
/// text, the last two). The cursor advances past the pair,
/// except at the end, where it stays.
fn transpose(text: &str, cursor: usize) -> KeyEdit {
    let chars: Vec<char> = text.chars().collect();
    let before = text[..cursor].chars().count();
    let edit = |text: Option<String>, cursor: usize| KeyEdit {
        text,
        anchor: cursor,
        cursor,
    };
    if chars.len() < 2 || before == 0 {
        return edit(None, cursor);
    }
    // The pair to swap: the char before the cursor and the one
    // at it, or the last two when the cursor is at the end.
    let first = if cursor == text.len() {
        before - 2
    } else {
        before - 1
    };
    let mut swapped = chars;
    swapped.swap(first, first + 1);
    let new_text: String = swapped.iter().collect();
    let new_cursor = if cursor == text.len() {
        cursor
    } else {
        swapped[..=first + 1].iter().map(|c| c.len_utf8()).sum()
    };
    edit(Some(new_text), new_cursor)
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cocoa_keys_move_and_delete() {
        let mut kill = String::new();
        // ^A / ^E jump to the ends; with shift they select.
        let edit = cocoa_key_edit("hello", 3, 3, "a", false, &mut kill).unwrap();
        assert_eq!((edit.anchor, edit.cursor), (0, 0));
        assert!(edit.text.is_none());
        let edit = cocoa_key_edit("hello", 0, 0, "e", true, &mut kill).unwrap();
        assert_eq!((edit.anchor, edit.cursor), (0, 5));
        // ^B collapses a selection to its start, else steps back
        // over a whole (multi-byte) character.
        let edit = cocoa_key_edit("aどb", 1, 4, "b", false, &mut kill).unwrap();
        assert_eq!((edit.anchor, edit.cursor), (1, 1));
        let edit = cocoa_key_edit("aどb", 4, 4, "b", false, &mut kill).unwrap();
        assert_eq!((edit.anchor, edit.cursor), (1, 1));
        // ^H deletes backwards, ^D forwards, both by character.
        let edit = cocoa_key_edit("aどb", 4, 4, "h", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("ab"));
        assert_eq!(edit.cursor, 1);
        let edit = cocoa_key_edit("aどb", 1, 1, "d", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("ab"));
        assert_eq!(edit.cursor, 1);
        // Not a binding.
        assert!(cocoa_key_edit("hello", 0, 0, "g", false, &mut kill).is_none());
    }

    #[test]
    fn cocoa_kill_yank_word_and_transpose() {
        let mut kill = String::new();
        // ^K kills to the end of the line, ^Y brings it back.
        let edit = cocoa_key_edit("hello world", 5, 5, "k", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("hello"));
        assert_eq!(kill, " world");
        let edit = cocoa_key_edit("hello", 5, 5, "y", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("hello world"));
        assert_eq!(edit.cursor, 11);
        // ^K over a selection kills the selection instead.
        let edit = cocoa_key_edit("hello", 1, 4, "k", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("ho"));
        assert_eq!(kill, "ell");
        // ^W deletes the word (and the spaces) before the cursor.
        let edit = cocoa_key_edit("hello  world", 12, 12, "w", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("hello  "));
        assert_eq!(edit.cursor, 7);
        // ^T swaps around the cursor, or the last two at the end.
        let edit = cocoa_key_edit("abcd", 2, 2, "t", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("acbd"));
        assert_eq!(edit.cursor, 3);
        let edit = cocoa_key_edit("abcd", 4, 4, "t", false, &mut kill).unwrap();
        assert_eq!(edit.text.as_deref(), Some("abdc"));
        assert_eq!(edit.cursor, 4);
    }
}
