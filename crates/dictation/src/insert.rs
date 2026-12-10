//! Text insertion with fallback: try the registered inserters in priority
//! order, remember the one that worked (per session and per app).
//!
//! This is the one place that turns [`Registry::inserters_for`] into "put
//! this text into the focused app": every inserter call is panic-guarded, a
//! failing inserter falls through to the next, and the inserter that worked
//! is preferred next time for the same app. Hosts use it through
//! [`Dictator::insert_text`](crate::Dictator::insert_text) (shares the
//! dictator's preferences) or build an [`Inserter`] themselves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use dint_core::InsertMethod;
use dint_plugin::{Registry, TargetApp, TextInserter};

use crate::{guard, lock, read};

/// Per app, the inserter that last worked for it (app id → inserter id).
/// Cheap to clone; clones share the same memory.
#[derive(Clone, Default)]
pub struct InsertPreferences(Arc<Mutex<HashMap<String, String>>>);

impl InsertPreferences {
    /// Id of the inserter that last worked for `app_id`, if any.
    pub fn get(&self, app_id: &str) -> Option<String> {
        lock(&self.0).get(app_id).cloned()
    }

    fn set(&self, app_id: &str, inserter: &str) {
        lock(&self.0).insert(app_id.to_owned(), inserter.to_owned());
    }
}

/// Insert-with-fallback for one target app. Keeps the inserter that worked
/// for subsequent calls (live dictation inserts piece by piece).
pub struct Inserter {
    registry: Arc<RwLock<Registry>>,
    target: TargetApp,
    preferred: InsertPreferences,
    working: Option<(String, Arc<dyn TextInserter>)>,
}

impl Inserter {
    /// `target = None` inserts into an unknown app (empty [`TargetApp`]).
    pub fn new(
        registry: Arc<RwLock<Registry>>,
        target: Option<TargetApp>,
        preferred: InsertPreferences,
    ) -> Self {
        Self { registry, target: target.unwrap_or_default(), preferred, working: None }
    }

    /// Insert `text`, returning the method that worked or a human message.
    ///
    /// Order: the inserter that worked on the previous call, then the
    /// remembered preference for this app, then the registry's priority
    /// order (only inserters that report `available` for the target).
    /// A panicking inserter counts as failed.
    pub fn insert(&mut self, text: &str) -> Result<InsertMethod, String> {
        let mut failed: Option<String> = None;
        if let Some((id, inserter)) = self.working.clone() {
            match try_insert(&inserter, &self.target, text) {
                Ok(()) => return Ok(inserter.method()),
                Err(e) => {
                    tracing::warn!(inserter = %id, %e, "inserter stopped working, trying others");
                    self.working = None;
                    failed = Some(id);
                }
            }
        }

        let mut list = read(&self.registry).inserters_for(&self.target);
        if let Some(pref) = self.preferred.get(&self.target.id)
            && let Some(pos) = list.iter().position(|(id, _)| *id == pref)
        {
            let item = list.remove(pos);
            list.insert(0, item);
        }
        list.retain(|(id, _)| Some(id) != failed.as_ref());
        if list.is_empty() {
            return Err(match failed {
                Some(id) => format!("Could not insert the text ({id} failed)"),
                None => "No way to insert text into this app is available".to_owned(),
            });
        }

        let mut last_err = String::new();
        for (id, inserter) in list {
            match try_insert(&inserter, &self.target, text) {
                Ok(()) => {
                    self.preferred.set(&self.target.id, &id);
                    let method = inserter.method();
                    self.working = Some((id, inserter));
                    return Ok(method);
                }
                Err(e) => {
                    tracing::warn!(inserter = %id, %e, "inserter failed, trying next");
                    last_err = format!("{id}: {e}");
                }
            }
        }
        Err(format!("Could not insert the text ({last_err})"))
    }
}

fn try_insert(inserter: &Arc<dyn TextInserter>, target: &TargetApp, text: &str) -> Result<(), String> {
    guard("text inserter", || inserter.insert(target, text).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dint_plugin::{Permission, Plugin, PluginError, PluginManifest, Registrar, Result as PResult};

    use super::*;

    #[derive(Clone, Copy)]
    enum Behaviour {
        Works,
        Unavailable,
        Fails,
        Panics,
    }

    struct Fake {
        method: InsertMethod,
        behaviour: Mutex<Behaviour>,
        calls: AtomicUsize,
        inserted: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(method: InsertMethod, behaviour: Behaviour) -> Arc<Self> {
            Arc::new(Self {
                method,
                behaviour: Mutex::new(behaviour),
                calls: AtomicUsize::new(0),
                inserted: Mutex::default(),
            })
        }
        fn set(&self, b: Behaviour) {
            *self.behaviour.lock().unwrap() = b;
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl TextInserter for Fake {
        fn method(&self) -> InsertMethod {
            self.method
        }
        fn available(&self, _: &TargetApp) -> bool {
            !matches!(*self.behaviour.lock().unwrap(), Behaviour::Unavailable)
        }
        fn insert(&self, _: &TargetApp, text: &str) -> PResult<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let b = *self.behaviour.lock().unwrap();
            match b {
                Behaviour::Works => {
                    self.inserted.lock().unwrap().push(text.to_owned());
                    Ok(())
                }
                Behaviour::Unavailable => panic!("insert called on an unavailable inserter"),
                Behaviour::Fails => Err(PluginError::Failed("no focused field".into())),
                Behaviour::Panics => panic!("inserter exploded"),
            }
        }
    }

    struct Inserters {
        manifest: PluginManifest,
        items: Vec<(&'static str, i32, Arc<Fake>)>,
    }

    impl Plugin for Inserters {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }
        fn register(&self, r: &mut Registrar<'_>) -> PResult<()> {
            for (id, prio, item) in &self.items {
                r.text_inserter(id, *prio, item.clone())?;
            }
            Ok(())
        }
    }

    fn registry(items: Vec<(&'static str, i32, Arc<Fake>)>) -> Arc<RwLock<Registry>> {
        let mut reg = Registry::new();
        reg.load(Arc::new(Inserters {
            manifest: PluginManifest::builtin("t.ins", "Inserters", &[Permission::InsertText]),
            items,
        }))
        .unwrap();
        Arc::new(RwLock::new(reg))
    }

    fn app(id: &str) -> Option<TargetApp> {
        Some(TargetApp { id: id.into(), ..Default::default() })
    }

    #[test]
    fn skips_unavailable_failing_and_panicking_inserters() {
        let unavailable = Fake::new(InsertMethod::Accessibility, Behaviour::Unavailable);
        let failing = Fake::new(InsertMethod::InputMethod, Behaviour::Fails);
        let panicking = Fake::new(InsertMethod::Keystrokes, Behaviour::Panics);
        let paste = Fake::new(InsertMethod::Paste, Behaviour::Works);
        let reg = registry(vec![
            ("ax", 0, unavailable.clone()),
            ("ime", 1, failing.clone()),
            ("keys", 2, panicking.clone()),
            ("paste", 3, paste.clone()),
        ]);

        let mut ins = Inserter::new(reg, app("com.example"), InsertPreferences::default());
        assert_eq!(ins.insert("hoi"), Ok(InsertMethod::Paste));
        assert_eq!(unavailable.calls(), 0, "unavailable inserters are never called");
        assert_eq!((failing.calls(), panicking.calls()), (1, 1));
        assert_eq!(*paste.inserted.lock().unwrap(), ["hoi"]);

        // The working inserter is reused directly for the next piece.
        assert_eq!(ins.insert(" daar"), Ok(InsertMethod::Paste));
        assert_eq!((failing.calls(), panicking.calls()), (1, 1));
    }

    #[test]
    fn remembers_the_preference_per_app() {
        let first = Fake::new(InsertMethod::Accessibility, Behaviour::Fails);
        let second = Fake::new(InsertMethod::Paste, Behaviour::Works);
        let reg = registry(vec![("a", 0, first.clone()), ("b", 1, second.clone())]);
        let prefs = InsertPreferences::default();

        Inserter::new(reg.clone(), app("com.example"), prefs.clone()).insert("x").unwrap();
        assert_eq!(prefs.get("com.example").as_deref(), Some("t.ins/b"));
        assert_eq!(first.calls(), 1);

        // A new inserter (next dictation) tries the remembered one first.
        first.set(Behaviour::Works);
        assert_eq!(
            Inserter::new(reg.clone(), app("com.example"), prefs.clone()).insert("y"),
            Ok(InsertMethod::Paste)
        );
        assert_eq!(first.calls(), 1, "preferred inserter went first");

        // Another app has no preference: priority order.
        assert_eq!(
            Inserter::new(reg, app("com.other"), prefs.clone()).insert("z"),
            Ok(InsertMethod::Accessibility)
        );
        assert_eq!(prefs.get("com.other").as_deref(), Some("t.ins/a"));
    }

    #[test]
    fn falls_back_when_the_working_inserter_breaks() {
        let first = Fake::new(InsertMethod::Accessibility, Behaviour::Works);
        let second = Fake::new(InsertMethod::Paste, Behaviour::Works);
        let reg = registry(vec![("a", 0, first.clone()), ("b", 1, second.clone())]);
        let mut ins = Inserter::new(reg, app("com.example"), InsertPreferences::default());
        assert_eq!(ins.insert("1"), Ok(InsertMethod::Accessibility));
        first.set(Behaviour::Panics);
        assert_eq!(ins.insert("2"), Ok(InsertMethod::Paste));
        assert_eq!(first.calls(), 2, "the broken one is not retried in the same call");
    }

    #[test]
    fn reports_a_message_when_nothing_works() {
        let reg = registry(vec![("a", 0, Fake::new(InsertMethod::Paste, Behaviour::Unavailable))]);
        let err = Inserter::new(reg, app("x"), InsertPreferences::default()).insert("t").unwrap_err();
        assert_eq!(err, "No way to insert text into this app is available");

        let reg = registry(vec![("a", 0, Fake::new(InsertMethod::Paste, Behaviour::Panics))]);
        let err = Inserter::new(reg, app("x"), InsertPreferences::default()).insert("t").unwrap_err();
        assert!(err.contains("t.ins/a") && err.contains("crashed"), "{err}");
    }
}
