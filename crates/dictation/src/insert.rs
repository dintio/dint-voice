//! Text insertion with fallback: try the registered inserters in priority
//! order, remember the one that worked (per session and per app).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use dint_core::InsertMethod;
use dint_plugin::{Registry, TargetApp, TextInserter};

use crate::{guard, lock, read};

/// App id → id of the inserter that last worked for it.
pub(crate) type Preferred = Arc<Mutex<HashMap<String, String>>>;

pub(crate) struct Inserter {
    registry: Arc<RwLock<Registry>>,
    target: TargetApp,
    preferred: Preferred,
    working: Option<(String, Arc<dyn TextInserter>)>,
}

impl Inserter {
    pub(crate) fn new(
        registry: Arc<RwLock<Registry>>,
        target: Option<TargetApp>,
        preferred: Preferred,
    ) -> Self {
        Self { registry, target: target.unwrap_or_default(), preferred, working: None }
    }

    /// Insert `text`, returning the method that worked or a human message.
    pub(crate) fn insert(&mut self, text: &str) -> Result<InsertMethod, String> {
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
        if let Some(pref) = lock(&self.preferred).get(&self.target.id).cloned()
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
                    lock(&self.preferred).insert(self.target.id.clone(), id.clone());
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
