use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use crate::hash::{ContentHash, hash_file};
use crate::target::{CommitMeta, SyncTarget};
use crate::{Result, SyncError};

/// Copies files into a folder (e.g. one kept in sync by Nextcloud, Dropbox or
/// iCloud Drive).
///
/// Layout under the root:
/// * `<relative_path>` or `files/<hash>`: the committed file;
/// * `.dint/partial/<hash>`: unfinished upload (resumes at its length);
/// * `.dint/objects/<hash>`: marker with the relative path of the blob;
/// * `.dint/meta/<hash>.jsonl`: one [`CommitMeta`] per commit.
///
/// Files appear atomically (rename from the partial), so the sync client never
/// picks up half a file.
pub struct DirTarget {
    root: PathBuf,
}

impl DirTarget {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for sub in ["partial", "objects", "meta"] {
            fs::create_dir_all(root.join(".dint").join(sub))?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn partial(&self, h: &ContentHash) -> PathBuf {
        self.root.join(".dint/partial").join(h.to_hex())
    }

    fn object(&self, h: &ContentHash) -> PathBuf {
        self.root.join(".dint/objects").join(h.to_hex())
    }

    /// Relative path of the committed blob, if any and still present.
    pub fn blob_path(&self, h: &ContentHash) -> Option<PathBuf> {
        let rel = fs::read_to_string(self.object(h)).ok()?;
        let p = self.root.join(rel.trim());
        p.is_file().then_some(p)
    }

    fn destination(&self, meta: &CommitMeta) -> Result<PathBuf> {
        let rel = match &meta.relative_path {
            Some(r) => safe_relative(r)?,
            None => PathBuf::from("files").join(meta.hash.to_hex()),
        };
        Ok(rel)
    }
}

/// Reject absolute paths, `..` and the internal `.dint` folder.
fn safe_relative(r: &str) -> Result<PathBuf> {
    let p = Path::new(r);
    let ok = !r.is_empty()
        && p.components().all(|c| matches!(c, Component::Normal(_)))
        && p.components().next().is_some_and(|c| c.as_os_str() != ".dint");
    if ok { Ok(p.to_path_buf()) } else { Err(SyncError::Permanent(format!("unsafe relative path {r:?}"))) }
}

impl SyncTarget for DirTarget {
    fn id(&self) -> String {
        format!("dir:{}", self.root.display())
    }

    fn has(&self, hash: &ContentHash) -> Result<bool> {
        Ok(self.blob_path(hash).is_some())
    }

    fn offset(&self, hash: &ContentHash, _size: u64) -> Result<u64> {
        let p = self.partial(hash);
        let f = OpenOptions::new().create(true).append(true).open(&p)?;
        Ok(f.metadata()?.len())
    }

    fn put_chunk(&self, hash: &ContentHash, offset: u64, bytes: &[u8]) -> Result<u64> {
        let mut f = OpenOptions::new().create(true).write(true).truncate(false).open(self.partial(hash))?;
        let have = f.metadata()?.len();
        if have != offset {
            return Err(SyncError::OffsetMismatch { expected: have });
        }
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(bytes)?;
        f.sync_data()?;
        Ok(offset + bytes.len() as u64)
    }

    fn commit(&self, meta: &CommitMeta) -> Result<()> {
        let rel = self.destination(meta)?;
        let dest = self.root.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        match self.blob_path(&meta.hash) {
            Some(existing) => {
                if existing != dest && !dest.exists() {
                    fs::copy(&existing, &dest)?;
                }
            }
            None => {
                let partial = self.partial(&meta.hash);
                let (h, size) = hash_file(&partial)?;
                if h != meta.hash || size != meta.size {
                    fs::remove_file(&partial)?;
                    return Err(SyncError::Permanent(format!("hash mismatch for {}", meta.hash)));
                }
                fs::rename(&partial, &dest)?;
                fs::write(self.object(&meta.hash), rel.to_string_lossy().as_bytes())?;
            }
        }
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(".dint/meta").join(format!("{}.jsonl", meta.hash.to_hex())))?;
        writeln!(log, "{}", serde_json::to_string(meta)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SyncItem;
    use crate::hash::hash_bytes;

    #[test]
    fn chunked_copy_commit_and_dedupe() {
        let dir = tempfile::tempdir().unwrap();
        let t = DirTarget::new(dir.path()).unwrap();
        let data = b"hello dint sync".repeat(100);
        let h = hash_bytes(&data);
        assert!(!t.has(&h).unwrap());
        assert_eq!(t.offset(&h, data.len() as u64).unwrap(), 0);
        let o = t.put_chunk(&h, 0, &data[..700]).unwrap();
        assert!(matches!(t.put_chunk(&h, 0, &data[..10]), Err(SyncError::OffsetMismatch { expected: 700 })));
        assert_eq!(t.offset(&h, 0).unwrap(), 700);
        t.put_chunk(&h, o, &data[700..]).unwrap();
        let meta = CommitMeta {
            hash: h,
            size: data.len() as u64,
            item: SyncItem::MeetingAudio,
            relative_path: Some("meetings/2026-12-09/a.ogg".into()),
            extra: serde_json::json!({"meeting": "m1"}),
        };
        t.commit(&meta).unwrap();
        assert!(t.has(&h).unwrap());
        assert_eq!(fs::read(dir.path().join("meetings/2026-12-09/a.ogg")).unwrap(), data);
        // Same content under another name: copied, no upload needed.
        t.commit(&CommitMeta { relative_path: Some("copy.ogg".into()), ..meta.clone() }).unwrap();
        assert_eq!(fs::read(dir.path().join("copy.ogg")).unwrap(), data);
        let log = fs::read_to_string(dir.path().join(format!(".dint/meta/{}.jsonl", h.to_hex()))).unwrap();
        assert_eq!(log.lines().count(), 2);
    }

    #[test]
    fn rejects_bad_paths_and_corrupt_partials() {
        let dir = tempfile::tempdir().unwrap();
        let t = DirTarget::new(dir.path()).unwrap();
        for bad in ["../x", "/etc/passwd", ".dint/objects/x", ""] {
            assert!(safe_relative(bad).is_err(), "{bad}");
        }
        let h = hash_bytes(b"abc");
        t.put_chunk(&h, 0, b"abd").unwrap();
        let meta = CommitMeta {
            hash: h,
            size: 3,
            item: SyncItem::Dictations,
            relative_path: None,
            extra: serde_json::json!({}),
        };
        assert!(matches!(t.commit(&meta), Err(SyncError::Permanent(_))));
        assert_eq!(t.offset(&h, 3).unwrap(), 0, "corrupt partial removed, restart from 0");
    }
}
