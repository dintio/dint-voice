//! Portable backend on top of `arboard` (used on Windows and Linux).
//!
//! Limitations, inherent to `arboard`:
//! * Only text, HTML, an RGBA image and a file list are captured; app-private
//!   formats (RTF, Office formats, ...) are not. Restore writes back the richest
//!   captured representation: file list, else image, else HTML (+ text), else text.
//! * There is no OS change counter, so changes are detected by hashing the
//!   readable contents. If the user copies exactly the text we wrote, that copy
//!   is not detected (and restoring is then harmless only if they meant to paste it).
//! * Linux: the process must stay alive while it owns the selection; the backend
//!   keeps its `arboard::Clipboard` for its whole lifetime. Wayland needs a
//!   compositor with the data-control protocol.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

#[cfg(target_os = "macos")]
use arboard::SetExtApple as _;
#[cfg(all(unix, not(target_os = "macos")))]
use arboard::SetExtLinux as _;
#[cfg(windows)]
use arboard::SetExtWindows as _;

use crate::{ClipItem, ClipboardBackend, ClipboardError, Result, Snapshot, formats};

struct Inner {
    clipboard: arboard::Clipboard,
    last_hash: u64,
    counter: u64,
}

/// `arboard`-based backend with hash-based change detection.
pub struct ArboardBackend {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for ArboardBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArboardBackend").finish_non_exhaustive()
    }
}

fn backend_err(err: arboard::Error) -> ClipboardError {
    match err {
        arboard::Error::ClipboardNotSupported => ClipboardError::Unavailable(err.to_string()),
        other => ClipboardError::Backend(other.to_string()),
    }
}

/// `Ok(None)` when the format is simply absent.
fn optional<T>(result: std::result::Result<T, arboard::Error>) -> Result<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(err) => Err(backend_err(err)),
    }
}

/// Hash of a list of formats; identical contents give identical hashes.
pub(crate) fn content_hash(item: &ClipItem) -> u64 {
    let mut hasher = DefaultHasher::new();
    item.formats.len().hash(&mut hasher);
    for (name, data) in &item.formats {
        name.hash(&mut hasher);
        data.hash(&mut hasher);
    }
    hasher.finish()
}

/// Convert file paths to the newline-separated [`formats::FILE_LIST`] encoding.
pub(crate) fn encode_file_list(paths: &[PathBuf]) -> Vec<u8> {
    paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n").into_bytes()
}

/// Inverse of [`encode_file_list`].
pub(crate) fn decode_file_list(data: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(data).lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

/// How a snapshot item will be written back with arboard's single-format setters.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RestorePlan {
    Clear,
    Files(Vec<PathBuf>),
    Image { width: usize, height: usize, rgba: Vec<u8> },
    Html { html: String, alt: Option<String> },
    Text(String),
}

pub(crate) fn plan_restore(snapshot: &Snapshot) -> RestorePlan {
    let Some(item) = snapshot.items.iter().find(|i| !i.formats.is_empty()) else {
        return RestorePlan::Clear;
    };
    let text = |fmt: &str| item.get(fmt).map(|d| String::from_utf8_lossy(d).into_owned());
    if let Some(files) = item.get(formats::FILE_LIST) {
        return RestorePlan::Files(decode_file_list(files));
    }
    for (name, data) in &item.formats {
        if let Some((width, height)) = formats::parse_image_rgba8(name) {
            return RestorePlan::Image { width, height, rgba: data.clone() };
        }
    }
    if let Some(html) = text(formats::HTML) {
        return RestorePlan::Html { html, alt: text(formats::TEXT) };
    }
    match text(formats::TEXT) {
        Some(t) => RestorePlan::Text(t),
        None => RestorePlan::Clear,
    }
}

impl ArboardBackend {
    /// Open the system clipboard.
    pub fn new() -> Result<Self> {
        let clipboard = arboard::Clipboard::new().map_err(backend_err)?;
        let backend = Self { inner: Mutex::new(Inner { clipboard, last_hash: 0, counter: 0 }) };
        {
            let mut inner = backend.lock();
            let item = Self::read_item(&mut inner.clipboard)?;
            inner.last_hash = content_hash(&item);
        }
        Ok(backend)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_item(cb: &mut arboard::Clipboard) -> Result<ClipItem> {
        let mut item = ClipItem::default();
        if let Some(text) = optional(cb.get().text())? {
            item = item.with(formats::TEXT, text);
        }
        if let Some(html) = optional(cb.get().html())? {
            item = item.with(formats::HTML, html);
        }
        if let Some(image) = optional(cb.get().image())? {
            item = item.with(formats::image_rgba8(image.width, image.height), image.bytes.into_owned());
        }
        if let Some(files) = optional(cb.get().file_list())? {
            item = item.with(formats::FILE_LIST, encode_file_list(&files));
        }
        Ok(item)
    }

    /// Update the counter from the current contents; returns the counter.
    fn observe(inner: &mut Inner, item: &ClipItem) -> u64 {
        let hash = content_hash(item);
        if hash != inner.last_hash {
            inner.last_hash = hash;
            inner.counter += 1;
        }
        inner.counter
    }

    /// Record our own write: always a new change, with the new hash as baseline.
    fn after_write(inner: &mut Inner) -> Result<u64> {
        let item = Self::read_item(&mut inner.clipboard)?;
        inner.last_hash = content_hash(&item);
        inner.counter += 1;
        Ok(inner.counter)
    }
}

impl ClipboardBackend for ArboardBackend {
    fn name(&self) -> &'static str {
        "arboard"
    }

    fn read_all(&self) -> Result<Snapshot> {
        let mut inner = self.lock();
        let item = Self::read_item(&mut inner.clipboard)?;
        let change_count = Self::observe(&mut inner, &item);
        let items = if item.formats.is_empty() { Vec::new() } else { vec![item] };
        Ok(Snapshot { items, change_count })
    }

    fn write_text(&self, text: &str, transient: bool) -> Result<u64> {
        let mut inner = self.lock();
        let set = inner.clipboard.set();
        let set = if transient { set.exclude_from_history() } else { set };
        set.text(text).map_err(backend_err)?;
        Self::after_write(&mut inner)
    }

    fn restore(&self, snapshot: &Snapshot) -> Result<u64> {
        let mut inner = self.lock();
        let cb = &mut inner.clipboard;
        match plan_restore(snapshot) {
            RestorePlan::Clear => cb.clear().map_err(backend_err)?,
            RestorePlan::Files(files) => cb.set().file_list(&files).map_err(backend_err)?,
            RestorePlan::Image { width, height, rgba } => cb
                .set()
                .image(arboard::ImageData { width, height, bytes: rgba.into() })
                .map_err(backend_err)?,
            RestorePlan::Html { html, alt } => cb.set().html(html, alt).map_err(backend_err)?,
            RestorePlan::Text(text) => cb.set().text(text).map_err(backend_err)?,
        }
        Self::after_write(&mut inner)
    }

    fn change_count(&self) -> Result<u64> {
        let mut inner = self.lock();
        let item = Self::read_item(&mut inner.clipboard)?;
        Ok(Self::observe(&mut inner, &item))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(item: ClipItem) -> Snapshot {
        Snapshot { items: vec![item], change_count: 0 }
    }

    #[test]
    fn hash_detects_content_and_format_changes() {
        let a = ClipItem::single(formats::TEXT, "a");
        assert_eq!(content_hash(&a), content_hash(&a.clone()));
        assert_ne!(content_hash(&a), content_hash(&ClipItem::single(formats::TEXT, "b")));
        assert_ne!(content_hash(&a), content_hash(&ClipItem::single(formats::HTML, "a")));
        assert_ne!(content_hash(&a), content_hash(&ClipItem::default()));
    }

    #[test]
    fn file_list_round_trip() {
        let files = vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c")];
        assert_eq!(decode_file_list(&encode_file_list(&files)), files);
    }

    #[test]
    fn restore_plan_prefers_richest_format() {
        assert_eq!(plan_restore(&Snapshot::default()), RestorePlan::Clear);
        assert_eq!(plan_restore(&snap(ClipItem::single(formats::TEXT, "t"))), RestorePlan::Text("t".into()));
        assert_eq!(
            plan_restore(&snap(ClipItem::single(formats::TEXT, "t").with(formats::HTML, "<i>t</i>"))),
            RestorePlan::Html { html: "<i>t</i>".into(), alt: Some("t".into()) }
        );
        let image = ClipItem::single(formats::TEXT, "t").with(formats::image_rgba8(1, 1), vec![1, 2, 3, 4]);
        assert_eq!(
            plan_restore(&snap(image)),
            RestorePlan::Image { width: 1, height: 1, rgba: vec![1, 2, 3, 4] }
        );
        let files = ClipItem::single(formats::TEXT, "t").with(formats::FILE_LIST, "/x");
        assert_eq!(plan_restore(&snap(files)), RestorePlan::Files(vec![PathBuf::from("/x")]));
        assert_eq!(plan_restore(&snap(ClipItem::single("app/private", "z"))), RestorePlan::Clear);
    }
}
