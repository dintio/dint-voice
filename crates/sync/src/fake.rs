use std::collections::HashMap;
use std::sync::Mutex;

use crate::hash::{ContentHash, hash_bytes};
use crate::target::{CommitMeta, SyncTarget};
use crate::{Result, SyncError};

/// In-memory target for tests, with failure injection.
#[derive(Default)]
pub struct FakeTarget {
    name: String,
    state: Mutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    blobs: HashMap<ContentHash, Vec<u8>>,
    partial: HashMap<ContentHash, Vec<u8>>,
    commits: Vec<CommitMeta>,
    /// `(offset, len)` of every accepted chunk.
    chunks: Vec<(u64, usize)>,
    /// Fail chunks once this many bytes of any partial upload are stored.
    fail_at_bytes: Option<u64>,
    /// Fail the next `n` calls of any kind (network down).
    offline_calls: u32,
}

impl FakeTarget {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), state: Mutex::default() }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Simulate a connection drop once a partial upload reaches `bytes`
    /// (the chunk that would cross it is rejected). One-shot.
    pub fn fail_at_bytes(&self, bytes: u64) {
        self.st().fail_at_bytes = Some(bytes);
    }

    /// Fail the next `n` calls with a transient error.
    pub fn go_offline(&self, n: u32) {
        self.st().offline_calls = n;
    }

    /// Simulate a server that stored more than the client knows (client crashed
    /// after sending, before persisting the new offset).
    pub fn append_partial(&self, hash: &ContentHash, bytes: &[u8]) {
        self.st().partial.entry(*hash).or_default().extend_from_slice(bytes);
    }

    pub fn blob(&self, hash: &ContentHash) -> Option<Vec<u8>> {
        self.st().blobs.get(hash).cloned()
    }

    pub fn partial_len(&self, hash: &ContentHash) -> Option<u64> {
        self.st().partial.get(hash).map(|p| p.len() as u64)
    }

    pub fn commits(&self) -> Vec<CommitMeta> {
        self.st().commits.clone()
    }

    pub fn chunk_log(&self) -> Vec<(u64, usize)> {
        self.st().chunks.clone()
    }

    fn check_online(st: &mut FakeState) -> Result<()> {
        if st.offline_calls > 0 {
            st.offline_calls -= 1;
            return Err(SyncError::Transient("fake target offline".into()));
        }
        Ok(())
    }
}

impl SyncTarget for FakeTarget {
    fn id(&self) -> String {
        format!("fake:{}", self.name)
    }

    fn has(&self, hash: &ContentHash) -> Result<bool> {
        let mut st = self.st();
        Self::check_online(&mut st)?;
        Ok(st.blobs.contains_key(hash))
    }

    fn offset(&self, hash: &ContentHash, _size: u64) -> Result<u64> {
        let mut st = self.st();
        Self::check_online(&mut st)?;
        Ok(st.partial.entry(*hash).or_default().len() as u64)
    }

    fn put_chunk(&self, hash: &ContentHash, offset: u64, bytes: &[u8]) -> Result<u64> {
        let mut st = self.st();
        Self::check_online(&mut st)?;
        let have = st.partial.get(hash).map_or(0, |p| p.len() as u64);
        if have != offset {
            return Err(SyncError::OffsetMismatch { expected: have });
        }
        if let Some(limit) = st.fail_at_bytes
            && offset + bytes.len() as u64 > limit
        {
            st.fail_at_bytes = None;
            return Err(SyncError::Transient("connection reset (injected)".into()));
        }
        st.partial.entry(*hash).or_default().extend_from_slice(bytes);
        st.chunks.push((offset, bytes.len()));
        Ok(offset + bytes.len() as u64)
    }

    fn commit(&self, meta: &CommitMeta) -> Result<()> {
        let mut st = self.st();
        Self::check_online(&mut st)?;
        if !st.blobs.contains_key(&meta.hash) {
            let data = st.partial.remove(&meta.hash).unwrap_or_default();
            if data.len() as u64 != meta.size || hash_bytes(&data) != meta.hash {
                return Err(SyncError::Permanent(format!("hash mismatch for {}", meta.hash)));
            }
            st.blobs.insert(meta.hash, data);
        }
        st.commits.push(meta.clone());
        Ok(())
    }
}
