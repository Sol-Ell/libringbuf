//! Track individual objects, including distinct clones of the same value.

use std::cell::{Cell, RefCell};

#[derive(Default)]
pub struct Tracker {
    created: RefCell<Vec<usize>>,
    dropped: RefCell<Vec<(usize, usize)>>,
    pub clones_before_panic: Cell<Option<usize>>,
}

pub struct Tracked<'a> {
    tracker: &'a Tracker,
    id: usize,
    pub value: usize,
}

impl Tracker {
    pub fn item(&self, value: usize) -> Tracked<'_> {
        let mut created = self.created.borrow_mut();
        let id = created.len();
        created.push(value);
        Tracked {
            tracker: self,
            id,
            value,
        }
    }

    // Every object must appear exactly once, either live or already dropped.
    // Counting drops alone could hide a double drop paired with a leak.
    pub fn assert_live<'a>(&self, live: impl IntoIterator<Item = &'a Tracked<'a>>) {
        let mut actual = self.dropped.borrow().clone();
        actual.extend(live.into_iter().map(|item| {
            assert!(std::ptr::eq(self, item.tracker));
            (item.id, item.value)
        }));
        actual.sort_unstable();
        let created = self.created.borrow();
        assert_eq!(actual.len(), created.len());
        for (id, &value) in created.iter().enumerate() {
            assert_eq!(actual[id], (id, value));
        }
    }

    pub fn assert_all_dropped(&self) {
        self.assert_live([]);
    }
}

impl Clone for Tracked<'_> {
    fn clone(&self) -> Self {
        if let Some(remaining) = self.tracker.clones_before_panic.get() {
            if remaining == 0 {
                panic!("clone panic");
            }
            self.tracker.clones_before_panic.set(Some(remaining - 1));
        }
        self.tracker.item(self.value)
    }
}

impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        self.tracker
            .dropped
            .borrow_mut()
            .push((self.id, self.value));
    }
}
