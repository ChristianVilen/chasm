//! Another worktree's changes coming in. Its commits, its files and their
//! first diffs are read apart and answered in any order, yet show together:
//! until then one line says they are being read. A part much slower than the
//! others isn't waited for, and what comes late takes the room kept for it,
//! so nothing that shows is moved by it.

use super::*;

/// How long the parts read are held for the rest, from the first of them on.
const TOGETHER: std::time::Duration = std::time::Duration::from_millis(500);

/// The changes of a worktree nothing was kept of, not shown yet.
#[derive(Default)]
pub(super) struct Arrival {
    /// Shows what there is by then, from the first part read on.
    late: Option<Task<()>>,
}

impl ChangesView {
    /// The panel is at another worktree. What was kept of it shows at once.
    pub(super) fn arriving(&mut self) {
        let kept = matches!(self.listing, Listing::Ready(_)) || self.timeline.history().is_some();
        self.arrival = (self.worktree.is_some() && !kept).then(Arrival::default);
        self.timeline.arrive();
    }

    /// Forgets what was asked of the worktree left. Its answers are for
    /// nobody, and what is asked of the next one doesn't wait for them.
    pub(super) fn abandon_reads(&mut self) {
        self.listing_req = None;
        self.listing_dirty = false;
        self.asked.clear();
        self.timeline.abandon_read();
        self.acting.abandon_read();
    }

    /// Nothing of the worktree shows yet.
    pub(super) fn held_back(&self) -> bool {
        self.arrival.is_some()
    }

    /// Something was read: shows the worktree once all that shows first is,
    /// or in a moment without the rest.
    pub(super) fn arrived(&mut self, cx: &mut Context<Self>) {
        if self.arrival.is_none() {
            return;
        }
        let history = !self.timeline.unread();
        let listed = !matches!(self.listing, Listing::Loading);
        if !history && !listed {
            return;
        }
        // Drawing the files would ask for their patches.
        let first: Vec<usize> = self.shown_files().into_iter().take(FETCHES).collect();
        for index in &first {
            self.want(*index, cx);
        }
        let read = |index: &usize| {
            (self.files().get(*index)).is_none_or(|file| {
                self.patches.contains_key(&file.path)
                    || (self.ignore_whitespace && file.whitespace_only)
            })
        };
        if history && listed && first.iter().all(read) {
            self.arrival = None;
            return cx.notify();
        }
        let Some(arrival) = &mut self.arrival else {
            return;
        };
        arrival.late.get_or_insert_with(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TOGETHER).await;
                this.update(cx, |this, cx| {
                    this.arrival = None;
                    cx.notify();
                })
                .ok();
            })
        });
    }
}
