//! Direct `MPNowPlayingInfoCenter` metadata updates.
//!
//! souvlaki reloads the artwork image from its URL on every
//! metadata update and replaces the whole info dictionary; with
//! the same icon every time, that churned a full-size bitmap per
//! track change (about 4 MB each, retained by the allocator).
//! Here the artwork object is built once and kept, and the
//! dictionary is merged rather than replaced, so a track change
//! touches only the keys that change. Commands and playback
//! state still go through souvlaki.

use std::ffi::{CString, c_void};

use block::ConcreteBlock;
use core_graphics::geometry::CGSize;
use objc::{class, msg_send, runtime::Object, sel, sel_impl};

type Id = *mut Object;

unsafe extern "C" {
    static MPMediaItemPropertyTitle: Id;
    static MPMediaItemPropertyArtist: Id;
    static MPMediaItemPropertyAlbumTitle: Id;
    static MPMediaItemPropertyArtwork: Id;
    static MPMediaItemPropertyPlaybackDuration: Id;
}

/// The Now Playing artwork: the app icon as an
/// `MPMediaItemArtwork`, built once and kept for the life of
/// the process (the image is retained and never released).
pub struct Artwork {
    artwork: Id,
}

impl Artwork {
    /// Build the artwork from PNG bytes; `None` when the image
    /// cannot be decoded.
    pub fn new(png: &[u8]) -> Option<Self> {
        unsafe {
            let data: Id = msg_send![
                class!(NSData),
                dataWithBytes: png.as_ptr().cast::<c_void>()
                length: png.len()
            ];
            if data.is_null() {
                return None;
            }
            let image: Id = msg_send![class!(NSImage), alloc];
            let image: Id = msg_send![image, initWithData: data];
            if image.is_null() {
                return None;
            }
            let _: () = msg_send![image, retain];
            let size: CGSize = msg_send![image, size];
            let handler = ConcreteBlock::new(move |_size: CGSize| -> Id { image }).copy();
            let artwork: Id = msg_send![class!(MPMediaItemArtwork), alloc];
            let artwork: Id = msg_send![artwork, initWithBoundsSize: size requestHandler: handler];
            if artwork.is_null() {
                return None;
            }
            let _: () = msg_send![artwork, retain];
            Some(Self { artwork })
        }
    }
}

/// Merge the track's metadata into the current info dictionary
/// and publish it, artwork included.
pub fn set_metadata(
    artwork: &Artwork,
    title: &str,
    artist: Option<&str>,
    album: Option<&str>,
    duration_secs: f64,
) {
    unsafe {
        let center: Id = msg_send![class!(MPNowPlayingInfoCenter), defaultCenter];
        let prev: Id = msg_send![center, nowPlayingInfo];
        let dict: Id = if prev.is_null() {
            msg_send![class!(NSMutableDictionary), dictionary]
        } else {
            msg_send![class!(NSMutableDictionary), dictionaryWithDictionary: prev]
        };
        set_string(dict, MPMediaItemPropertyTitle, Some(title));
        set_string(dict, MPMediaItemPropertyArtist, artist);
        set_string(dict, MPMediaItemPropertyAlbumTitle, album);
        let duration: Id = msg_send![class!(NSNumber), numberWithDouble: duration_secs];
        let _: () =
            msg_send![dict, setObject: duration forKey: MPMediaItemPropertyPlaybackDuration];
        let _: () = msg_send![dict, setObject: artwork.artwork forKey: MPMediaItemPropertyArtwork];
        let _: () = msg_send![center, setNowPlayingInfo: dict];
    }
}

fn set_string(dict: Id, key: Id, value: Option<&str>) {
    unsafe {
        match value {
            Some(text) => {
                let string = ns_string(text);
                let _: () = msg_send![dict, setObject: string forKey: key];
            }
            None => {
                let _: () = msg_send![dict, removeObjectForKey: key];
            }
        }
    }
}

fn ns_string(value: &str) -> Id {
    unsafe {
        let sanitized = value.replace('\0', "");
        let c_string = CString::new(sanitized).expect("sanitized strings contain no interior NUL");
        msg_send![class!(NSString), stringWithUTF8String: c_string.as_ptr()]
    }
}
