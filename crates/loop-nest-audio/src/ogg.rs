//! A minimal Ogg page scanner and packet reader.
//!
//! The engine deliberately bypasses symphonia's demuxer for seeking:
//! the demuxer seeks by bisection, which dominates seek latency. A
//! page index built once at load (header scan only) maps any PCM
//! position to the containing page, and packets are then read
//! directly from that page onward.
//!
//! Only what Vorbis-in-Ogg needs is implemented: one logical stream,
//! page headers, segment tables, packet reassembly across pages.
//! CRCs are not verified (the decoder is the authority on content).

use std::{fs::File, io, mem};

/// One Ogg page, as recorded by the index scan.
#[derive(Debug, Clone, Copy)]
pub struct PageInfo {
    pub offset: u64,
    /// Granule position: PCM frame position at the end of the last
    /// packet completed on this page. -1 when the page completes no
    /// packet.
    pub granule: i64,
    /// The first packet on this page continues from the previous page.
    pub continued: bool,
}

const PAGE_HEADER_MIN: usize = 27;

/// One positioned read: the file operation whose spelling
/// differs between Unix and Windows. May return fewer bytes
/// than the buffer holds, at the end of the file.
#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;

    file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;

    file.seek_read(buf, offset)
}

/// Fill `buf` from `offset`, or fail at the end of the file:
/// the loop std's Unix-only `read_exact_at` runs, spelled out
/// so Windows takes the same path.
fn read_exact_at(file: &File, buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match read_at(file, &mut buf[filled..], offset) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(n) => {
                filled += n;
                offset += n as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Scan the file's page headers and return the pages of the first
/// logical stream. Stops at that stream's EOS page, so a chained
/// second stream (which this engine rejects by design) never enters
/// the index.
///
/// The scan reads through a small sliding buffer: a page costs
/// one buffer refill per few hundred pages, not the two positioned
/// reads per page a naive walk needs, and no whole-file copy is
/// ever held.
///
/// # Errors
///
/// Returns an I/O error if the file cannot be read.
///
/// # Panics
///
/// Never panics on file contents: malformed headers end or resync
/// the scan. (The fixed-size header slices are length-checked by
/// construction.)
pub fn scan_pages(file: &File) -> io::Result<Vec<PageInfo>> {
    let file_len = file.metadata()?.len();
    let mut scanner = PageScanner::new(file, file_len);
    let mut pages = Vec::new();
    let mut serial: Option<u32> = None;
    let mut offset: u64 = 0;

    while offset + PAGE_HEADER_MIN as u64 <= file_len {
        let header = scanner.bytes_at(offset, PAGE_HEADER_MIN)?;
        if header.len() < PAGE_HEADER_MIN {
            break; // Truncated final page.
        }
        if &header[0..4] != b"OggS" || header[4] != 0 {
            // Lost sync: scan forward for the next capture pattern.
            match scanner.find_capture(offset + 1)? {
                Some(next) => {
                    offset = next;
                    continue;
                }
                None => break,
            }
        }
        let header_type = header[5];
        let granule = i64::from_le_bytes(header[6..14].try_into().unwrap());
        let page_serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
        let num_segments = header[26] as usize;

        let segments = scanner.bytes_at(offset + PAGE_HEADER_MIN as u64, num_segments)?;
        if segments.len() < num_segments {
            break; // Truncated final page.
        }
        let payload: u64 = segments.iter().map(|&s| u64::from(s)).sum();
        let size = PAGE_HEADER_MIN as u64 + num_segments as u64 + payload;
        if offset + size > file_len {
            break; // Truncated final page.
        }

        let stream_serial = *serial.get_or_insert(page_serial);
        if page_serial == stream_serial {
            let eos = header_type & 0x04 != 0;
            pages.push(PageInfo {
                offset,
                granule,
                continued: header_type & 0x01 != 0,
            });
            if eos {
                break;
            }
        }
        offset += size;
    }
    Ok(pages)
}

/// A sliding read window over the file being scanned. Access is
/// monotone (offsets only move forward), so a refill always reads
/// the next chunk at the requested offset.
struct PageScanner<'a> {
    file: &'a File,
    file_len: u64,
    buf: Vec<u8>,
    start: u64,
    len: usize,
}

impl<'a> PageScanner<'a> {
    fn new(file: &'a File, file_len: u64) -> Self {
        Self {
            file,
            file_len,
            buf: vec![0; 256 * 1024],
            start: 0,
            len: 0,
        }
    }

    /// The bytes at `offset`, up to `n` of them (fewer only at the
    /// end of the file), refilling the buffer from `offset` when
    /// they are not already covered. `n` must not exceed the
    /// buffer size.
    fn bytes_at(&mut self, offset: u64, n: usize) -> io::Result<&[u8]> {
        if offset < self.start || offset + n as u64 > self.start + self.len as u64 {
            self.len = read_at(self.file, &mut self.buf, offset)?;
            self.start = offset;
        }
        let rel = (offset - self.start) as usize;
        let avail = self.len - rel;
        Ok(&self.buf[rel..rel + avail.min(n)])
    }

    /// The next capture pattern at or after `from`, if any.
    fn find_capture(&mut self, from: u64) -> io::Result<Option<u64>> {
        let file_len = self.file_len;
        let mut pos = from;
        while pos < file_len {
            let hay = self.bytes_at(pos, self.buf.len())?;
            if let Some(i) = hay.windows(4).position(|w| w == b"OggS") {
                return Ok(Some(pos + i as u64));
            }
            if pos + hay.len() as u64 >= file_len {
                return Ok(None); // The whole tail has been searched.
            }
            // Keep a 3-byte overlap so a pattern split across
            // refills is found, but always advance: a final chunk
            // of at most 3 bytes would otherwise loop forever.
            pos += (hay.len() as u64).saturating_sub(3).max(1);
        }
        Ok(None)
    }
}

/// A packet reassembled from page segments.
pub struct PacketData {
    pub data: Vec<u8>,
    pub completes_on_page: usize,
    /// True when this is the tail of a packet that began before the
    /// cursor's starting page. Such packets must not be fed to a
    /// decoder; they exist so the cursor can skip them.
    pub partial: bool,
}

/// A forward packet cursor over the indexed pages. Reads page
/// payloads on demand and reassembles packets across page borders.
pub struct PacketCursor {
    load_next: usize,
    loaded: Option<usize>,
    payload: Vec<u8>,
    payload_pos: usize,
    segments: Vec<u8>,
    segment_pos: usize,
    partial: Vec<u8>,
    next_is_partial: bool,
    started: bool,
}

impl Default for PacketCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketCursor {
    #[must_use]
    pub fn new() -> Self {
        PacketCursor {
            load_next: 0,
            loaded: None,
            payload: Vec::new(),
            payload_pos: 0,
            segments: Vec::new(),
            segment_pos: 0,
            partial: Vec::new(),
            next_is_partial: false,
            started: false,
        }
    }

    /// Position the cursor at the start of the given page. The first
    /// packet returned afterwards is flagged partial when the page
    /// continues a packet from before.
    pub fn set_page(&mut self, page: usize, pages: &[PageInfo]) {
        self.load_next = page;
        self.loaded = None;
        self.payload.clear();
        self.payload_pos = 0;
        self.segments.clear();
        self.segment_pos = 0;
        self.partial.clear();
        self.next_is_partial = pages.get(page).is_some_and(|p| p.continued);
        self.started = true;
    }

    /// Take back a packet buffer `next_packet` handed out, so the
    /// next packet assembles into its capacity instead of
    /// allocating afresh. Oversized buffers (a setup header, say)
    /// are dropped rather than retained for the cursor's life.
    pub fn recycle(&mut self, mut data: Vec<u8>) {
        const MAX_RETAINED: usize = 16 * 1024;
        if self.partial.is_empty()
            && data.capacity() > self.partial.capacity()
            && data.capacity() <= MAX_RETAINED
        {
            data.clear();
            self.partial = data;
        }
    }

    fn load_page(&mut self, file: &File, pages: &[PageInfo]) -> io::Result<bool> {
        let Some(info) = pages.get(self.load_next) else {
            return Ok(false);
        };
        let mut header = [0u8; PAGE_HEADER_MIN];
        read_exact_at(file, &mut header, info.offset)?;
        let num_segments = header[26] as usize;
        self.segments.clear();
        self.segments.resize(num_segments, 0);
        read_exact_at(
            file,
            &mut self.segments,
            info.offset + PAGE_HEADER_MIN as u64,
        )?;
        let payload_len: usize = self.segments.iter().map(|&s| s as usize).sum();
        self.payload.clear();
        self.payload.resize(payload_len, 0);
        read_exact_at(
            file,
            &mut self.payload,
            info.offset + PAGE_HEADER_MIN as u64 + num_segments as u64,
        )?;
        self.payload_pos = 0;
        self.segment_pos = 0;
        self.loaded = Some(self.load_next);
        self.load_next += 1;
        Ok(true)
    }

    /// Read the next packet, or None at the end of the indexed pages.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if a page cannot be read.
    ///
    /// # Panics
    ///
    /// Panics only if the page index disagrees with the file
    /// (payload slices are bounded by the scanned page sizes);
    /// indexes built by [`scan_pages`] cannot trigger this.
    pub fn next_packet(
        &mut self,
        file: &File,
        pages: &[PageInfo],
    ) -> io::Result<Option<PacketData>> {
        if !self.started {
            return Ok(None);
        }
        loop {
            if self.segment_pos >= self.segments.len() {
                if !self.load_page(file, pages)? {
                    return Ok(None);
                }
                if self.segments.is_empty() {
                    continue; // A page with no segments carries no packet data.
                }
            }
            while self.segment_pos < self.segments.len() {
                let seg_len = self.segments[self.segment_pos] as usize;
                self.segment_pos += 1;
                self.partial
                    .extend_from_slice(&self.payload[self.payload_pos..self.payload_pos + seg_len]);
                self.payload_pos += seg_len;
                if seg_len < 255 {
                    let data = mem::take(&mut self.partial);
                    let partial = self.next_is_partial;
                    self.next_is_partial = false;
                    return Ok(Some(PacketData {
                        data,
                        completes_on_page: self.loaded.expect("a page is loaded"),
                        partial,
                    }));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycled_packet_buffer_is_reused() {
        let mut cursor = PacketCursor::new();
        let mut data = Vec::with_capacity(4096);
        data.extend_from_slice(&[1, 2, 3]);
        let ptr = data.as_ptr();
        cursor.recycle(data);
        assert_eq!(cursor.partial.len(), 0);
        assert_eq!(cursor.partial.capacity(), 4096);
        assert_eq!(cursor.partial.as_ptr(), ptr);
    }

    #[test]
    fn oversized_packet_buffer_is_not_retained() {
        let mut cursor = PacketCursor::new();
        cursor.recycle(Vec::with_capacity(64 * 1024));
        assert_eq!(cursor.partial.capacity(), 0);
    }
}
