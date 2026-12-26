//! Session history: where this tab has been and where Back/Forward lead.
//!
//! One list per tab, never shared between tabs. An entry is a *destination*, not
//! a document: back and forward re-run the pipeline for the stored URL and
//! restore the stored scroll offset, rather than keeping a live `Document` (and
//! its decoded images) alive per entry. That is the bfcache trade — memory stays
//! proportional to the URL bar's history, not to the heaviest page visited, at
//! the cost of a re-parse that the HTTP cache usually serves from memory.
//!
//! The engine owns *when* an entry appears:
//!
//! * a link, a form or a typed address [`History::push`]es (forward entries
//!   after the live one are dropped, as they must be);
//! * a reload [`History::replace`]es, so reloading ten times leaves one entry;
//! * `location.replace()` and a redirect of the initial navigation replace too,
//!   because the page they came from is not meant to be reachable by Back.

/// One destination in the tab's list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Fully serialised URL, fragment included.
    pub url: String,
    /// Title as it was when we left the page — the tab strip and the Back menu
    /// show that, not whatever the page is called now.
    pub title: String,
    /// Scroll offset to restore, in CSS pixels.
    pub scroll_y: f32,
    /// JSON state written by `history.pushState`/`replaceState`, or `null` for an ordinary entry.
    /// It is data rather than a JavaScript value so it can cross the realm thread safely.
    pub state: String,
}

impl Entry {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            title: String::new(),
            scroll_y: 0.0,
            state: "null".into(),
        }
    }
}

/// The tab's back/forward list.
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    /// Position of the live entry; `None` while the list is empty.
    index: Option<usize>,
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every entry, oldest first — the shell's history menu.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry the tab is looking at.
    pub fn current(&self) -> Option<&Entry> {
        self.index.map(|i| &self.entries[i])
    }

    pub fn can_back(&self) -> bool {
        self.index.map_or(false, |i| i > 0)
    }

    pub fn can_forward(&self) -> bool {
        self.index.map_or(false, |i| i + 1 < self.entries.len())
    }

    /// A new destination: everything after the live entry dies.
    pub fn push(&mut self, e: Entry) {
        match self.index {
            Some(i) => {
                self.entries.truncate(i + 1);
                self.entries.push(e);
                self.index = Some(self.entries.len() - 1);
            }
            None => {
                self.entries.push(e);
                self.index = Some(0);
            }
        }
    }

    /// Overwrite the live entry, growing the list only if it is still empty.
    pub fn replace(&mut self, e: Entry) {
        match self.index {
            Some(i) => self.entries[i] = e,
            None => {
                self.entries.push(e);
                self.index = Some(0);
            }
        }
    }

    /// Move one step back and report where to go.
    pub fn back(&mut self) -> Option<Entry> {
        let i = self.index?;
        if i == 0 {
            return None;
        }
        self.index = Some(i - 1);
        Some(self.entries[i - 1].clone())
    }

    /// Move one step forward and report where to go.
    pub fn forward(&mut self) -> Option<Entry> {
        let i = self.index?;
        if i + 1 >= self.entries.len() {
            return None;
        }
        self.index = Some(i + 1);
        Some(self.entries[i + 1].clone())
    }

    /// Move by an arbitrary number of entries, leaving the cursor untouched when the destination
    /// is outside the list. `history.go` uses this rather than repeatedly moving and risking a
    /// partial traversal when the requested delta is too large.
    pub fn go(&mut self, delta: isize) -> Option<Entry> {
        let current = self.index? as isize;
        let target = current.checked_add(delta)?;
        if target < 0 || target >= self.entries.len() as isize {
            return None;
        }
        self.index = Some(target as usize);
        Some(self.entries[target as usize].clone())
    }

    /// Remember where the reader was before we leave this entry.
    pub fn set_scroll(&mut self, y: f32) {
        if let Some(i) = self.index {
            self.entries[i].scroll_y = y;
        }
    }

    /// Retitle the live entry; true when the list actually changed, so the
    /// caller knows a tab strip has to be redrawn.
    pub fn set_title(&mut self, title: &str) -> bool {
        let Some(i) = self.index else { return false };
        if self.entries[i].title == title {
            return false;
        }
        self.entries[i].title = title.to_string();
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_walks_forward_entries_off() {
        let mut h = History::new();
        assert!(!h.can_back() && !h.can_forward());
        h.push(Entry::new("a"));
        h.push(Entry::new("b"));
        h.push(Entry::new("c"));
        assert_eq!(h.current().unwrap().url, "c");
        assert!(h.can_back());
        h.back();
        h.back();
        assert_eq!(h.current().unwrap().url, "a");
        assert!(h.can_forward());
        // A new destination drops b and c: forward history does not survive it.
        h.push(Entry::new("d"));
        assert_eq!(h.len(), 2);
        assert!(!h.can_forward());
        assert_eq!(h.entries()[1].url, "d");
    }

    #[test]
    fn replace_keeps_the_list_the_same_length() {
        let mut h = History::new();
        h.push(Entry::new("a"));
        h.push(Entry::new("b"));
        h.replace(Entry::new("b2"));
        assert_eq!(h.len(), 2);
        assert_eq!(h.current().unwrap().url, "b2");
        assert_eq!(h.entries()[0].url, "a", "the previous page is untouched");
    }

    #[test]
    fn back_and_forward_stop_at_the_ends() {
        let mut h = History::new();
        assert!(h.back().is_none(), "an empty list goes nowhere");
        h.push(Entry::new("a"));
        assert!(h.back().is_none());
        h.push(Entry::new("b"));
        assert_eq!(h.back().unwrap().url, "a");
        assert!(h.back().is_none());
        assert_eq!(h.forward().unwrap().url, "b");
        assert!(h.forward().is_none());
    }

    #[test]
    fn go_validates_the_whole_delta_before_moving() {
        let mut h = History::new();
        h.push(Entry::new("a"));
        h.push(Entry::new("b"));
        h.push(Entry::new("c"));
        assert_eq!(h.back().unwrap().url, "b");
        assert_eq!(h.go(1).unwrap().url, "c");
        assert!(h.go(2).is_none());
        assert_eq!(h.current().unwrap().url, "c");
        assert_eq!(h.go(-2).unwrap().url, "a");
        assert!(h.go(-1).is_none());
        assert_eq!(h.current().unwrap().url, "a");
    }

    #[test]
    fn scroll_and_title_land_on_the_live_entry() {
        let mut h = History::new();
        h.push(Entry::new("a"));
        h.set_scroll(240.0);
        h.back();
        h.push(Entry::new("b"));
        assert_eq!(
            h.entries()[0].scroll_y,
            240.0,
            "the offset we left a page at"
        );
        assert!(h.set_title("B"));
        assert!(
            !h.set_title("B"),
            "retitling to the same name changes nothing"
        );
        assert_eq!(h.current().unwrap().title, "B");
        h.clear();
        assert!(h.is_empty() && h.current().is_none());
    }
}
