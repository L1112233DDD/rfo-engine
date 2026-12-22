//! In-memory copy of the `kv_store` table plus the writes MariaDB has not confirmed yet.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

pub type SyncKvStore = Arc<Mutex<KvStore>>;

/// `kv_store.k` and `players.name` compare case-insensitively in MariaDB; this is the same rule here.
pub fn fold(s: &str) -> String {
    s.to_lowercase()
}

#[derive(Default)]
pub struct KvStore {
    values: HashMap<String, String>,
    /// Folded key -> the spelling in `values`, so "econ:cash:ali" finds the row "econ:cash:Ali".
    spelling: HashMap<String, String>,
    dirty: HashMap<String, String>,
}

impl KvStore {
    fn stored_key<'a>(&'a self, key: &'a str) -> &'a str {
        if self.values.contains_key(key) {
            return key;
        }
        self.spelling.get(&fold(key)).map_or(key, String::as_str)
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        self.values.get(self.stored_key(key))
    }

    fn insert(&mut self, key: String, val: String) {
        self.spelling.entry(fold(&key)).or_insert_with(|| key.clone());
        self.values.insert(key, val);
    }

    /// An unchanged value is already stored, waiting in `dirty`, or being saved right now.
    pub fn set(&mut self, key: &str, val: String) {
        let key = self.stored_key(key).to_string();
        if self.values.get(&key) == Some(&val) {
            return;
        }
        self.dirty.insert(key.clone(), val.clone());
        self.insert(key, val);
    }

    /// Installs the rows read from MariaDB. A stored row beats a value set before the load,
    /// because that value was computed without knowing the stored one.
    pub fn hydrate(&mut self, rows: Vec<(String, String)>) {
        let stored: HashSet<String> = rows.iter().map(|(k, _)| fold(k)).collect();
        let early = std::mem::take(self);
        for (k, v) in rows {
            self.insert(k, v);
        }
        for (k, v) in early.values {
            if !stored.contains(&fold(&k)) {
                self.insert(k, v);
            }
        }
        self.dirty = early.dirty;
        self.dirty.retain(|k, _| !stored.contains(&fold(k)));
    }

    pub fn take_dirty(&mut self) -> HashMap<String, String> {
        std::mem::take(&mut self.dirty)
    }

    /// Puts back writes that failed, unless a newer value arrived meanwhile.
    pub fn requeue(&mut self, failed: Vec<(String, String)>) {
        for (k, v) in failed {
            self.dirty.entry(k).or_insert(v);
        }
    }

    pub fn dirty_len(&self) -> usize {
        self.dirty.len()
    }
}

#[derive(Debug)]
pub enum SaveError {
    /// MariaDB did not answer: the rest of the batch would fail too.
    Unavailable(String),
    /// MariaDB refused this one row.
    Rejected(String),
}

/// Saves every pending write once and returns how many are still pending because they failed.
/// Must only run in one task at a time, otherwise an old value could land after a newer one.
pub async fn flush<F, Fut>(store: &SyncKvStore, save: F) -> usize
where
    F: Fn(String, String) -> Fut,
    Fut: Future<Output = Result<(), SaveError>>,
{
    let mut batch = match store.lock() {
        Ok(mut s) => s.take_dirty().into_iter(),
        Err(_) => return 0,
    };
    let mut failed = Vec::new();
    while let Some((k, v)) = batch.next() {
        match save(k.clone(), v.clone()).await {
            Ok(()) => {}
            Err(SaveError::Rejected(e)) => {
                tracing::warn!("MariaDB refused kv '{k}': {e}; kept for retry");
                failed.push((k, v));
            }
            Err(SaveError::Unavailable(e)) => {
                failed.push((k, v));
                failed.extend(batch.by_ref());
                tracing::warn!("MariaDB unavailable: {e}; {} kv write(s) kept for retry", failed.len());
            }
        }
    }
    let count = failed.len();
    if let Ok(mut s) = store.lock() {
        s.requeue(failed);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(rows: &[(&str, &str)]) -> SyncKvStore {
        let mut s = KvStore::default();
        s.hydrate(rows.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        Arc::new(Mutex::new(s))
    }

    fn get(s: &SyncKvStore, k: &str) -> Option<String> {
        s.lock().unwrap().get(k).cloned()
    }

    #[test]
    fn keys_ignore_case_and_keep_the_stored_spelling() {
        let s = store(&[("econ:cash:ali", "100000")]);
        assert_eq!(get(&s, "econ:cash:Ali").as_deref(), Some("100000"));
        s.lock().unwrap().set("econ:cash:ALI", "100500".into());
        assert_eq!(get(&s, "econ:cash:ali").as_deref(), Some("100500"));
        let dirty = s.lock().unwrap().take_dirty();
        assert_eq!(dirty.into_iter().collect::<Vec<_>>(), [("econ:cash:ali".into(), "100500".into())]);
    }

    #[test]
    fn rows_that_differ_only_by_case_are_not_merged() {
        let s = store(&[("k:ali", "1"), ("k:Ali", "2")]);
        assert_eq!(get(&s, "k:ali").as_deref(), Some("1"));
        assert_eq!(get(&s, "k:Ali").as_deref(), Some("2"));
    }

    #[test]
    fn late_load_never_loses_stored_values() {
        let s = store(&[]);
        {
            let mut g = s.lock().unwrap();
            g.set("econ:cash:Ali", "500".into());
            g.set("new", "x".into());
            g.hydrate(vec![("econ:cash:ali".into(), "100000".into())]);
        }
        assert_eq!(get(&s, "econ:cash:Ali").as_deref(), Some("100000"));
        assert_eq!(get(&s, "new").as_deref(), Some("x"));
        let dirty = s.lock().unwrap().take_dirty();
        assert_eq!(dirty.into_keys().collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn unchanged_values_are_not_written_again() {
        let s = store(&[("a", "1")]);
        s.lock().unwrap().set("a", "1".into());
        assert_eq!(s.lock().unwrap().dirty_len(), 0);
    }

    #[tokio::test]
    async fn outage_keeps_every_write_and_the_newest_value() {
        let s = store(&[]);
        for (k, v) in [("a", "1"), ("b", "1"), ("c", "1")] {
            s.lock().unwrap().set(k, v.into());
        }
        let calls = std::cell::Cell::new(0);
        let left = flush(&s, |_, _| {
            calls.set(calls.get() + 1);
            // Lua writes a newer value while the old one is being saved.
            s.lock().unwrap().set("a", "2".into());
            async { Err(SaveError::Unavailable("down".into())) }
        })
        .await;
        assert_eq!((left, calls.get()), (3, 1), "stops at the first connection failure");

        let saved = Mutex::new(HashMap::new());
        let left = flush(&s, |k, v| {
            saved.lock().unwrap().insert(k, v);
            async { Ok(()) }
        })
        .await;
        assert_eq!(left, 0);
        let saved = saved.into_inner().unwrap();
        assert_eq!(saved.len(), 3);
        assert_eq!(saved["a"], "2");
    }

    #[tokio::test]
    async fn one_refused_row_does_not_block_the_others() {
        let s = store(&[]);
        for k in ["a", "bad", "c"] {
            s.lock().unwrap().set(k, "1".into());
        }
        let left = flush(&s, |k, _| async move {
            if k == "bad" { Err(SaveError::Rejected("no".into())) } else { Ok(()) }
        })
        .await;
        assert_eq!(left, 1);
        let dirty = s.lock().unwrap().take_dirty();
        assert_eq!(dirty.into_keys().collect::<Vec<_>>(), ["bad"]);
    }
}
