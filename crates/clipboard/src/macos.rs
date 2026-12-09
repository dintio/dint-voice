//! macOS backend: raw `NSPasteboard` items and types.
//!
//! Snapshots copy every item and every type as raw data (text, RTF, HTML,
//! images, file URLs, app-private types), so a restore is byte-exact. Lazily
//! promised types are resolved while reading. `NSPasteboard` objects are not
//! `Send`, so the backend stores the pasteboard name and looks it up per call.

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

use crate::{ClipItem, ClipboardBackend, ClipboardError, Result, Snapshot, formats};

/// Retries when the pasteboard changes while it is being read.
const READ_ATTEMPTS: usize = 3;

/// `NSPasteboard`-based backend (general pasteboard by default).
#[derive(Debug, Clone)]
pub struct MacPasteboard {
    /// `None` = general pasteboard.
    name: Option<String>,
}

fn count(pb: &NSPasteboard) -> u64 {
    // changeCount is a non-negative, monotonically increasing NSInteger.
    pb.changeCount().max(0) as u64
}

fn write_items(pb: &NSPasteboard, items: &[ClipItem]) -> Result<u64> {
    pb.clearContents();
    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .iter()
        .filter(|item| !item.formats.is_empty())
        .map(|item| {
            let ns_item = NSPasteboardItem::new();
            for (ty, data) in &item.formats {
                ns_item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(ty));
            }
            ProtocolObject::from_retained(ns_item)
        })
        .collect();
    if !objects.is_empty() && !pb.writeObjects(&NSArray::from_retained_slice(&objects)) {
        return Err(ClipboardError::Backend("NSPasteboard writeObjects failed".into()));
    }
    Ok(count(pb))
}

impl MacPasteboard {
    /// The system-wide general pasteboard (what Cmd+C / Cmd+V use).
    pub fn general() -> Self {
        Self { name: None }
    }

    /// A private, uniquely named pasteboard (for tests; does not touch the user's clipboard).
    pub fn unique() -> Self {
        let name = autoreleasepool(|_| NSPasteboard::pasteboardWithUniqueName().name().to_string());
        Self { name: Some(name) }
    }

    fn with<R>(&self, f: impl FnOnce(&NSPasteboard) -> R) -> R {
        autoreleasepool(|_| {
            let pb = match &self.name {
                None => NSPasteboard::generalPasteboard(),
                Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
            };
            f(&pb)
        })
    }
}

impl ClipboardBackend for MacPasteboard {
    fn name(&self) -> &'static str {
        "macos-nspasteboard"
    }

    fn read_all(&self) -> Result<Snapshot> {
        self.with(|pb| {
            for _ in 0..READ_ATTEMPTS {
                let before = count(pb);
                let items = pb
                    .pasteboardItems()
                    .map(|items| {
                        items
                            .to_vec()
                            .into_iter()
                            .map(|item| ClipItem {
                                formats: item
                                    .types()
                                    .to_vec()
                                    .into_iter()
                                    .filter_map(|ty| {
                                        item.dataForType(&ty).map(|d| (ty.to_string(), d.to_vec()))
                                    })
                                    .collect(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if count(pb) == before {
                    return Ok(Snapshot { items, change_count: before });
                }
            }
            Err(ClipboardError::Backend("pasteboard kept changing while reading".into()))
        })
    }

    fn write_text(&self, text: &str, transient: bool) -> Result<u64> {
        // SAFETY: reading an immutable framework constant.
        let string_type = unsafe { NSPasteboardTypeString }.to_string();
        let mut item = ClipItem::single(string_type, text.as_bytes());
        if transient {
            for marker in formats::TRANSIENT_MARKERS {
                item = item.with(marker, Vec::new());
            }
        }
        self.with(|pb| write_items(pb, std::slice::from_ref(&item)))
    }

    fn restore(&self, snapshot: &Snapshot) -> Result<u64> {
        self.with(|pb| write_items(pb, &snapshot.items))
    }

    fn change_count(&self) -> Result<u64> {
        Ok(self.with(count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClipboardService, Restored};
    use std::sync::Arc;

    fn rich_items() -> Vec<ClipItem> {
        vec![
            ClipItem::single(formats::MAC_TEXT, "hello")
                .with("public.rtf", b"{\\rtf1 hello}".to_vec())
                .with("io.dint.test.private", vec![0, 1, 2, 255]),
            ClipItem::single("public.png", vec![0x89, b'P', b'N', b'G']),
        ]
    }

    #[test]
    #[ignore = "needs a macOS login session (pasteboard server); uses a private pasteboard"]
    fn private_pasteboard_round_trip() {
        let pb = MacPasteboard::unique();
        pb.restore(&Snapshot { items: rich_items(), change_count: 0 }).unwrap();
        let before = pb.read_all().unwrap();
        // The pasteboard may add derived types (e.g. UTF-16 text); every original type must be there.
        assert_eq!(before.items.len(), 2);
        for (got, want) in before.items.iter().zip(rich_items()) {
            for (ty, data) in &want.formats {
                assert_eq!(got.get(ty), Some(data.as_slice()), "{ty}");
            }
        }

        let svc = ClipboardService::new(Arc::new(pb.clone()));
        let ticket = svc.paste_session("dictated").unwrap();
        let during = pb.read_all().unwrap();
        assert_eq!(during.text().as_deref(), Some("dictated"));
        assert!(during.is_marked_transient());
        assert_eq!(svc.restore(ticket).unwrap(), Restored::Restored);
        assert_eq!(pb.read_all().unwrap().items, before.items);

        let ticket = svc.paste_session("dictated").unwrap();
        pb.restore(&Snapshot { items: vec![ClipItem::single(formats::MAC_TEXT, "user")], change_count: 0 })
            .unwrap();
        assert_eq!(svc.restore(ticket).unwrap(), Restored::SkippedUserChanged);
        assert_eq!(pb.read_all().unwrap().text().as_deref(), Some("user"));
    }

    #[test]
    #[ignore = "MANUAL: touches the real general pasteboard (restores it afterwards)"]
    fn general_pasteboard_restores_user_clipboard() {
        let svc = ClipboardService::system().unwrap();
        let before = svc.read().unwrap();
        let ticket = svc.paste_session("Dint clipboard test").unwrap();
        assert_eq!(svc.read().unwrap().text().as_deref(), Some("Dint clipboard test"));
        let outcome = svc.restore(ticket).unwrap();
        assert!(matches!(outcome, Restored::Restored | Restored::NothingToRestore));
        assert_eq!(svc.read().unwrap().items, before.items);
    }
}
