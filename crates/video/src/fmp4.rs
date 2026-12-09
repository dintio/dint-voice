//! Minimal fragmented-MP4 box scanning: find top-level boxes and fragment
//! boundaries while streaming, and cut a truncated file back to its last
//! complete fragment for crash recovery.

use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{VideoError, VideoResult};

/// A complete top-level box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp4Box {
    pub kind: [u8; 4],
    pub offset: u64,
    pub size: u64,
}

impl Mp4Box {
    pub fn kind_str(&self) -> &str {
        std::str::from_utf8(&self.kind).unwrap_or("????")
    }

    pub fn end(&self) -> u64 {
        self.offset + self.size
    }
}

/// Incremental scanner over a byte stream of top-level boxes.
#[derive(Debug, Default, Clone)]
pub struct BoxScanner {
    offset: u64,
    header: Vec<u8>,
    remaining: u64,
    current: Option<([u8; 4], u64, u64)>,
    error: Option<String>,
    /// End offset of the last complete fragment (`moof` + `mdat`) or init segment.
    safe_end: u64,
    in_fragment: bool,
    has_moov: bool,
    fragments: u64,
}

impl BoxScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; returns boxes completed by this chunk.
    pub fn push(&mut self, mut data: &[u8]) -> Vec<Mp4Box> {
        let mut done = Vec::new();
        while !data.is_empty() && self.error.is_none() {
            if self.current.is_none() {
                let need = if self.header.len() >= 8 && self.header[..4] == [0, 0, 0, 1] { 16 } else { 8 };
                let take = (need - self.header.len()).min(data.len());
                self.header.extend_from_slice(&data[..take]);
                data = &data[take..];
                if self.header.len() < need {
                    continue;
                }
                let size32 = u32::from_be_bytes(self.header[..4].try_into().unwrap());
                if size32 == 1 && need == 8 {
                    continue; // read the 64-bit size next round
                }
                let kind: [u8; 4] = self.header[4..8].try_into().unwrap();
                let size = if size32 == 1 {
                    u64::from_be_bytes(self.header[8..16].try_into().unwrap())
                } else {
                    u64::from(size32)
                };
                if size32 == 0 || size < self.header.len() as u64 {
                    self.error = Some(format!("box {:?} at {} has size {size}", kind, self.offset));
                    break;
                }
                self.remaining = size - self.header.len() as u64;
                self.current = Some((kind, self.offset, size));
                self.header.clear();
            }
            let take = (self.remaining.min(data.len() as u64)) as usize;
            data = &data[take..];
            self.remaining -= take as u64;
            if self.remaining == 0 {
                let (kind, offset, size) = self.current.take().unwrap();
                self.offset = offset + size;
                let b = Mp4Box { kind, offset, size };
                self.on_box(&b);
                done.push(b);
            }
        }
        done
    }

    fn on_box(&mut self, b: &Mp4Box) {
        match &b.kind {
            b"moov" => {
                self.has_moov = true;
                self.safe_end = b.end();
            }
            b"moof" => self.in_fragment = true,
            b"mdat" if self.in_fragment => {
                self.in_fragment = false;
                self.fragments += 1;
                self.safe_end = b.end();
            }
            b"ftyp" | b"free" | b"skip" | b"styp" | b"sidx" | b"mfra" | b"mdat" if !self.in_fragment => {
                self.safe_end = b.end();
            }
            _ => {}
        }
    }

    /// Bytes consumed so far.
    pub fn offset(&self) -> u64 {
        self.offset + self.current.map_or(0, |(_, _, size)| size - self.remaining)
    }

    /// End of the last complete fragment; everything up to here is playable.
    pub fn safe_end(&self) -> u64 {
        self.safe_end
    }

    pub fn fragments(&self) -> u64 {
        self.fragments
    }

    pub fn has_moov(&self) -> bool {
        self.has_moov
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Result of [`repair_fmp4`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairedMp4 {
    pub original_len: u64,
    pub len: u64,
    pub fragments: u64,
}

/// Truncate a fragmented MP4 to its last complete fragment. Errors when the
/// file has no init segment (`moov`) at all.
pub fn repair_fmp4(path: &Path) -> VideoResult<RepairedMp4> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let original_len = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;
    let mut scanner = BoxScanner::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        scanner.push(&buf[..n]);
        if scanner.error().is_some() {
            break;
        }
    }
    if !scanner.has_moov() {
        return Err(VideoError::NotFragmented(format!("{} has no complete moov", path.display())));
    }
    let len = scanner.safe_end();
    if len < original_len {
        f.set_len(len)?;
        f.sync_data()?;
    }
    Ok(RepairedMp4 { original_len, len, fragments: scanner.fragments() })
}

#[cfg(test)]
pub(crate) fn test_box(kind: &[u8; 4], payload: usize) -> Vec<u8> {
    let mut v = ((payload + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend(std::iter::repeat_n(0xAB, payload));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_file() -> Vec<u8> {
        let mut v = test_box(b"ftyp", 16);
        v.extend(test_box(b"moov", 100));
        for _ in 0..3 {
            v.extend(test_box(b"moof", 40));
            v.extend(test_box(b"mdat", 500));
        }
        v
    }

    #[test]
    fn scans_in_any_chunking() {
        let data = sample_file();
        for chunk in [1, 3, 7, 64, data.len()] {
            let mut s = BoxScanner::new();
            let boxes: Vec<_> = data.chunks(chunk).flat_map(|c| s.push(c)).collect();
            let kinds: Vec<_> = boxes.iter().map(|b| b.kind_str().to_string()).collect();
            assert_eq!(
                kinds,
                ["ftyp", "moov", "moof", "mdat", "moof", "mdat", "moof", "mdat"],
                "chunk {chunk}"
            );
            assert_eq!(s.fragments(), 3);
            assert_eq!(s.safe_end(), data.len() as u64);
            assert_eq!(s.offset(), data.len() as u64);
            assert!(s.error().is_none());
        }
    }

    #[test]
    fn large_size_and_bad_size() {
        let mut v = 1u32.to_be_bytes().to_vec();
        v.extend_from_slice(b"mdat");
        v.extend_from_slice(&20u64.to_be_bytes());
        v.extend_from_slice(&[0; 4]);
        let mut s = BoxScanner::new();
        let b = s.push(&v);
        assert_eq!(b, vec![Mp4Box { kind: *b"mdat", offset: 0, size: 20 }]);
        let mut s = BoxScanner::new();
        s.push(&[0, 0, 0, 4, b'b', b'a', b'd', b'!']);
        assert!(s.error().is_some());
    }

    #[test]
    fn repair_cuts_to_last_complete_fragment() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.mp4.part");
        let full = sample_file();
        // Cut in the middle of the third mdat.
        let cut = full.len() - 100;
        std::fs::write(&p, &full[..cut]).unwrap();
        let r = repair_fmp4(&p).unwrap();
        let two_frags = full.len() - (48 + 508);
        assert_eq!(r, RepairedMp4 { original_len: cut as u64, len: two_frags as u64, fragments: 2 });
        assert_eq!(std::fs::metadata(&p).unwrap().len(), two_frags as u64);
        // moof without its mdat is dropped as well.
        std::fs::write(&p, &full[..two_frags + 48]).unwrap();
        assert_eq!(repair_fmp4(&p).unwrap().len, two_frags as u64);
        // Idempotent.
        assert_eq!(repair_fmp4(&p).unwrap().len, two_frags as u64);
        // No moov → error.
        std::fs::write(&p, test_box(b"ftyp", 8)).unwrap();
        assert!(matches!(repair_fmp4(&p), Err(VideoError::NotFragmented(_))));
    }
}
