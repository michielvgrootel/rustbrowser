//! Origin-scoped Web Storage shared by a browsing profile.
//!
//! `localStorage` lives in a [`crate::Client`], so clones of that client share it just as they
//! share cookies and the HTTP cache. The same map type is also useful for a tab's `sessionStorage`:
//! the map is per tab, while its keys are still origins.

use std::collections::BTreeMap;

/// String keys and values, partitioned by serialized origin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebStorage {
    origins: BTreeMap<String, BTreeMap<String, String>>,
}

impl WebStorage {
    /// A stable snapshot of one origin. A missing origin is simply empty storage.
    pub fn entries(&self, origin: &str) -> BTreeMap<String, String> {
        self.origins.get(origin).cloned().unwrap_or_default()
    }

    /// Set a string value for an origin and key.
    pub fn set(&mut self, origin: &str, key: String, value: String) {
        self.origins
            .entry(origin.to_string())
            .or_default()
            .insert(key, value);
    }

    /// Remove one key, returning its old value when it existed.
    pub fn remove(&mut self, origin: &str, key: &str) -> Option<String> {
        let removed = self
            .origins
            .get_mut(origin)
            .and_then(|entries| entries.remove(key));
        if self.origins.get(origin).is_some_and(BTreeMap::is_empty) {
            self.origins.remove(origin);
        }
        removed
    }

    /// Empty one origin without touching any other origin.
    pub fn clear_origin(&mut self, origin: &str) {
        self.origins.remove(origin);
    }

    /// Empty the whole map, as profile browsing-data clearing must.
    pub fn clear_all(&mut self) {
        self.origins.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_isolated_and_clearing_one_preserves_the_others() {
        let mut storage = WebStorage::default();
        storage.set("https://example.test", "theme".into(), "dark".into());
        storage.set("http://example.test", "theme".into(), "light".into());
        storage.set("https://example.test", "consent".into(), "yes".into());

        assert_eq!(storage.entries("https://example.test").len(), 2);
        assert_eq!(
            storage.entries("http://example.test").get("theme"),
            Some(&"light".to_string())
        );
        assert!(storage.entries("https://other.test").is_empty());

        assert_eq!(
            storage.remove("https://example.test", "theme"),
            Some("dark".to_string())
        );
        assert_eq!(storage.remove("https://example.test", "theme"), None);
        storage.clear_origin("https://example.test");
        assert!(storage.entries("https://example.test").is_empty());
        assert_eq!(storage.entries("http://example.test").len(), 1);

        storage.clear_all();
        assert!(storage.entries("http://example.test").is_empty());
    }
}
