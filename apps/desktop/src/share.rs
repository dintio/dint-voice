//! Save and share what Dint Voice made: the macOS share sheet
//! (`NSSharingServicePicker`: AirDrop, Mail, Messages, …) for files and text,
//! safe copies to a place the user picks, and a staging folder that gives
//! shared files a readable name.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use tauri::{AppHandle, Manager as _};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

/// Staged copies older than this are removed before the next share.
const STAGE_KEEP: Duration = Duration::from_secs(24 * 3600);
/// Longest file stem in bytes (APFS: 255 bytes per name).
const STEM_MAX_BYTES: usize = 200;

/// Where the Share button sits, in CSS pixels of the calling window.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
#[ts(rename = "Anchor")]
pub struct AnchorArg {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One thing to hand to the share sheet. Read only by the macOS share
/// sheet; elsewhere `show` returns "not available".
#[derive(Debug, Clone)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum ShareItem {
    File(PathBuf),
    Text(String),
}

/// Anchor rectangle in the content view's coordinates (pure; tested): the
/// webview measures from the top, a non-flipped `NSView` from the bottom.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn anchor_in_view(a: AnchorArg, view_height: f64, flipped: bool) -> (f64, f64, f64, f64) {
    let w = a.width.max(1.0);
    let h = a.height.max(1.0);
    let y = if flipped { a.y } else { view_height - a.y - h };
    (a.x, y, w, h)
}

/// A file name from a user title (pure; tested): no path separators, `:`
/// or control characters; never empty.
pub(crate) fn file_stem(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '.' | '(' | ')') { c } else { '_' })
        .collect();
    let s = s.trim().trim_start_matches('.').trim();
    // APFS allows 255 bytes per name; leave room for a stamp and extension.
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if i + c.len_utf8() > STEM_MAX_BYTES {
            break;
        }
        end = i + c.len_utf8();
    }
    let s = s[..end].trim_end();
    if s.is_empty() { "Dint Voice".to_owned() } else { s.to_owned() }
}

/// `2026-12-15 08.15` in the offset that was in effect at `t` (summer or
/// winter time), without `:` (Finder shows it as `/`).
pub(crate) fn local_stamp(t: time::OffsetDateTime) -> String {
    let offset = time::UtcOffset::local_offset_at(t).unwrap_or(time::UtcOffset::UTC);
    stamp(t.to_offset(offset))
}

/// `stamp` of a time already in the wanted offset (pure; tested).
pub(crate) fn stamp(t: time::OffsetDateTime) -> String {
    format!("{:04}-{:02}-{:02} {:02}.{:02}", t.year(), u8::from(t.month()), t.day(), t.hour(), t.minute())
}

/// True when both paths are the same file on disk (symlinks, case-insensitive
/// APFS paths and hard links included).
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return x.dev() == y.dev() && x.ino() == y.ino();
        }
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Copy `src` to `dest` (pure fs; tested). Refuses to copy a file onto
/// itself (`fs::copy` would truncate it to zero first) and removes a partial
/// copy when the copy fails.
pub(crate) fn copy_out(src: &Path, dest: &Path) -> Result<(), String> {
    if same_file(src, dest) {
        return Err("Choose another place: that is the original file itself.".into());
    }
    std::fs::copy(src, dest).map(|_| ()).map_err(|e| {
        let _ = std::fs::remove_file(dest);
        format!("Could not save the file: {e}")
    })
}

/// A fresh folder under `root` for one shared file, after removing folders
/// older than `keep` (fs; tested). The share target reads the file later,
/// so it cannot be deleted right away.
pub(crate) fn stage_dir_in(root: &Path, keep: Duration) -> std::io::Result<PathBuf> {
    sweep_stages(root, keep);
    let dir = root.join(uuid::Uuid::now_v7().to_string());
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Remove staged shares older than `keep` (`Duration::ZERO`: all of them).
pub(crate) fn sweep_stages(root: &Path, keep: Duration) {
    if let Ok(entries) = std::fs::read_dir(root) {
        let now = SystemTime::now();
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| now.duration_since(t).unwrap_or_default() > keep);
            if keep.is_zero() || old {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

fn stage_root(app: &AppHandle) -> PathBuf {
    app.state::<AppState>().dirs.root().join("share")
}

/// Startup: drop stages from earlier runs that are past [`STAGE_KEEP`].
pub fn sweep_old(app: &AppHandle) {
    sweep_stages(&stage_root(app), STAGE_KEEP);
}

/// After the user deleted a recording or meeting: drop every staged copy,
/// so no shared copy outlives what the user deleted. Staged files are never
/// the only copy of anything.
pub fn forget_all(app: &AppHandle) {
    sweep_stages(&stage_root(app), Duration::ZERO);
}

/// Staging folder for one shared file in the app's data dir.
pub fn stage_dir(app: &AppHandle) -> CmdResult<PathBuf> {
    Ok(stage_dir_in(&stage_root(app), STAGE_KEEP)?)
}

/// `src` under a readable `name` for sharing: a hard link (free) or a copy.
/// Blocking (the copy); call from `spawn_blocking`.
pub fn stage_file(app: &AppHandle, src: &Path, name: &str) -> CmdResult<PathBuf> {
    let dest = stage_dir(app)?.join(name);
    if std::fs::hard_link(src, &dest).is_err() {
        copy_out(src, &dest)?;
    }
    Ok(dest)
}

/// Save a copy of `src` via a native save dialog (`name` proposed, `ext`
/// filter); returns the saved path (`None` = cancelled).
pub async fn save_copy(
    app: &AppHandle,
    title: &str,
    src: PathBuf,
    name: String,
    ext: &str,
) -> CmdResult<Option<String>> {
    let Some(dest) = ask_save_path(app, title, name, ext).await else { return Ok(None) };
    let target = dest.clone();
    tauri::async_runtime::spawn_blocking(move || copy_out(&src, &target))
        .await
        .map_err(CmdError::from)?
        .map_err(CmdError::from)?;
    Ok(Some(dest.display().to_string()))
}

/// Native save dialog; `None` when cancelled.
pub async fn ask_save_path(app: &AppHandle, title: &str, name: String, ext: &str) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt as _;
    let dialog =
        app.dialog().file().set_title(title).set_file_name(name).add_filter(ext.to_uppercase(), &[ext]);
    crate::commands::dialog_path(|done| dialog.save_file(done)).await
}

/// Open the share sheet next to `anchor` in `window`.
pub async fn show(window: tauri::WebviewWindow, items: Vec<ShareItem>, anchor: AnchorArg) -> CmdResult<()> {
    #[cfg(target_os = "macos")]
    {
        let (tx, mut rx) = tauri::async_runtime::channel::<Result<(), String>>(1);
        let w = window.clone();
        window
            .run_on_main_thread(move || {
                let _ = tx.try_send(mac::show(&w, &items, anchor));
            })
            .map_err(CmdError::from)?;
        rx.recv().await.unwrap_or_else(|| Err("share sheet did not open".into())).map_err(CmdError::from)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, items, anchor);
        Err("Sharing is only available on macOS in this version.".into())
    }
}

/// Share plain text (a dictation, a transcript).
#[tauri::command]
pub async fn share_text(window: tauri::WebviewWindow, text: String, anchor: AnchorArg) -> CmdResult<()> {
    if text.trim().is_empty() {
        return Err("Nothing to share".into());
    }
    show(window, vec![ShareItem::Text(text)], anchor).await
}

module_commands!(share_text);

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;

    use objc2::AnyThread as _;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSSharingServicePicker, NSView};
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSURL};

    use super::{AnchorArg, ShareItem, anchor_in_view};

    thread_local! {
        /// The open picker: kept alive until the next one replaces it.
        static PICKER: RefCell<Option<Retained<NSSharingServicePicker>>> = const { RefCell::new(None) };
    }

    /// Must run on the main thread.
    pub fn show(window: &tauri::WebviewWindow, items: &[ShareItem], anchor: AnchorArg) -> Result<(), String> {
        let ptr = window.ns_view().map_err(|e| e.to_string())?;
        if ptr.is_null() {
            return Err("window has no view".into());
        }
        // SAFETY: `ns_view` is the live content view of `window`; we are on the main thread.
        let view: &NSView = unsafe { &*(ptr as *const NSView) };
        let objects: Vec<Retained<AnyObject>> = items
            .iter()
            .map(|i| match i {
                ShareItem::File(p) => Retained::into_super(Retained::into_super(NSURL::fileURLWithPath(
                    &NSString::from_str(&p.to_string_lossy()),
                ))),
                ShareItem::Text(t) => Retained::into_super(Retained::into_super(NSString::from_str(t))),
            })
            .collect();
        let refs: Vec<&AnyObject> = objects.iter().map(|o| &**o).collect();
        let array = NSArray::from_slice(&refs);
        // SAFETY: the items are NSURLs and NSStrings, which conform to NSPasteboardWriting.
        let picker =
            unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &array) };
        let (x, y, w, h) = anchor_in_view(anchor, view.bounds().size.height, view.isFlipped());
        let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        picker.showRelativeToRect_ofView_preferredEdge(rect, view, NSRectEdge::MinY);
        PICKER.with(|p| *p.borrow_mut() = Some(picker));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_anchor_flips_to_the_views_bottom_left_origin() {
        let a = AnchorArg { x: 700.0, y: 590.0, width: 60.0, height: 24.0 };
        // Non-flipped NSView (origin bottom-left), 640 pt high.
        assert_eq!(anchor_in_view(a, 640.0, false), (700.0, 26.0, 60.0, 24.0));
        // Flipped view: same as the webview.
        assert_eq!(anchor_in_view(a, 640.0, true), (700.0, 590.0, 60.0, 24.0));
        // A zero-size anchor still gives AppKit a rect to point at.
        let z = AnchorArg { x: 1.0, y: 2.0, width: 0.0, height: 0.0 };
        assert_eq!(anchor_in_view(z, 100.0, true), (1.0, 2.0, 1.0, 1.0));
    }

    #[test]
    fn file_stems_are_safe_and_never_empty() {
        assert_eq!(file_stem("Meeting 15 Dec 08:15"), "Meeting 15 Dec 08_15");
        assert_eq!(file_stem("a/b\\c"), "a_b_c");
        assert_eq!(file_stem("  ..hidden "), "hidden");
        assert_eq!(file_stem(""), "Dint Voice");
        assert_eq!(file_stem("Café (team)"), "Café (team)");
        assert_eq!(file_stem(&"x".repeat(300)).len(), STEM_MAX_BYTES);
        // Multi-byte titles are cut on a char boundary, by bytes.
        let cjk = file_stem(&"会議".repeat(100));
        assert!(cjk.len() <= STEM_MAX_BYTES && cjk.chars().all(|c| c == '会' || c == '議'));
        assert!(format!("{cjk} 2026-12-15 08.15.m4a").len() <= 255);
    }

    #[test]
    fn stamps_have_no_colons() {
        let t = time::macros::datetime!(2026-12-15 08:05:09 +01:00);
        assert_eq!(stamp(t), "2026-12-15 08.05");
    }

    #[test]
    #[cfg(unix)]
    fn copy_out_copies_and_never_truncates_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("x-screen.mp4");
        std::fs::write(&src, b"video bytes").unwrap();
        // A normal copy.
        let dest = dir.path().join("Saved.mp4");
        copy_out(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"video bytes");
        // Onto itself, through a symlinked folder and a hard link: refused, source intact.
        let link_dir = dir.path().join("alias");
        std::os::unix::fs::symlink(dir.path(), &link_dir).unwrap();
        let hard = dir.path().join("hard.mp4");
        std::fs::hard_link(&src, &hard).unwrap();
        for same in [src.clone(), link_dir.join("x-screen.mp4"), hard] {
            assert!(copy_out(&src, &same).is_err(), "{same:?} is the original");
            assert_eq!(std::fs::read(&src).unwrap(), b"video bytes", "source untouched via {same:?}");
        }
        // A failed copy leaves no partial file behind.
        let gone = dir.path().join("gone.mp4");
        let out = dir.path().join("out.mp4");
        assert!(copy_out(&gone, &out).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn stage_dirs_are_fresh_and_old_ones_are_swept() {
        let root = tempfile::tempdir().unwrap();
        let a = stage_dir_in(root.path(), Duration::from_secs(3600)).unwrap();
        std::fs::write(a.join("f.mp4"), b"x").unwrap();
        let b = stage_dir_in(root.path(), Duration::from_secs(3600)).unwrap();
        assert_ne!(a, b);
        assert!(a.join("f.mp4").is_file(), "recent stage kept (still being shared)");
        // Everything is "old" with keep = 0 after a moment.
        std::thread::sleep(Duration::from_millis(20));
        let c = stage_dir_in(root.path(), Duration::ZERO).unwrap();
        assert!(!a.exists() && !b.exists(), "old stages removed");
        assert!(c.is_dir());
        // Forget all (after a delete): even a fresh stage goes.
        sweep_stages(root.path(), Duration::ZERO);
        assert!(!c.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
