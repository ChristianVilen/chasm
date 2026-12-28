//! Closing the window: what is typed is saved on every host first.

use super::*;

impl HostRegistry {
    /// Flushes unsaved drafts on every remote host and returns whether any
    /// remote host still has unsaved edits or in-flight attachment imports.
    /// Used by self-restart, since [`crate::kept`] only persists local drafts.
    pub fn save_remote_drafts(cx: &mut App) -> bool {
        let Some(registry) = Self::try_global(cx) else {
            return false;
        };
        let handles = registry.read(cx).handles();
        let mut pending = false;
        for host in handles.iter().filter(|h| !h.id().is_local()) {
            pending |= host.actions.update(cx, |a, cx| {
                let unsaved = a.unsaved_count() > 0 || a.any_importing();
                if unsaved {
                    a.flush_all_drafts(cx);
                }
                unsaved
            });
        }
        pending
    }

    /// Coordinates window close across all registered hosts in two phases:
    /// 1. Flush drafts on every host concurrently and wait until all connected
    ///    hosts settle (or `CLOSE_WAIT` expires) without discarding blank tabs.
    /// 2. Check aggregate unsaved counts across every host. If any host holds
    ///    close, surface one visible warning and return without discarding any
    ///    host's untouched tabs. Only when closing is approved dispatch
    ///    `DiscardUntouched` to connected non-revoked hosts.
    pub fn window_should_close(window: &mut Window, cx: &mut App) -> bool {
        let Some(registry) = Self::try_global(cx) else {
            return true;
        };
        let mut entries: Vec<(HostHandle, String)> = {
            let r = registry.read(cx);
            r.handles()
                .into_iter()
                .map(|h| {
                    let name = r
                        .entry(h.id())
                        .map_or_else(|| h.id().to_string(), |e| e.display_name().to_owned());
                    (h, name)
                })
                .collect()
        };
        let all_handles: Vec<HostHandle> = entries.iter().map(|(h, _)| h.clone()).collect();
        // A local chasmd that refused the app takes no drafts: save local
        // drafts and typed content to disk for the next process, leaving only
        // remote hosts (if any) to flush or hold.
        let superseded = SyncHub::try_global(cx).is_some_and(|h| h.read(cx).state().superseded());
        if superseded {
            let views = crate::shell::typed_in(window, cx);
            match crate::kept::save_closing(views, cx) {
                Ok(()) => entries.retain(|(h, _)| !h.id().is_local()),
                Err(err) => eprintln!("chasm-app: keep unsaved drafts: {err}"),
            }
        }
        if entries.is_empty() {
            return true;
        }
        if entries.len() == 1 && entries[0].0.id().is_local() {
            return Actions::window_should_close_for(&entries[0].0.actions, window, cx);
        }
        let mut any_connected = false;
        let mut any_closing = false;
        for (h, _) in &entries {
            h.actions.update(cx, |a, cx| {
                if a.is_closing() {
                    any_closing = true;
                } else {
                    a.flush_all_drafts(cx);
                    if a.is_connected(cx) {
                        any_connected = true;
                    }
                }
            });
        }
        if any_closing {
            return false;
        }
        if !any_connected {
            let approved = Self::decide_close(&entries, &all_handles, cx);
            if approved {
                crate::shell::leave_typed(window, cx);
            }
            return approved;
        }
        let handle = window.window_handle();
        for (h, _) in &entries {
            h.actions.update(cx, |a, _| a.set_closing(true));
        }
        cx.spawn(async move |cx| {
            let deadline = Instant::now() + CLOSE_WAIT;
            // Phase 1: wait for drafts/imports to settle without discarding tabs.
            while Instant::now() < deadline {
                let all_settled = cx.update(|cx| {
                    entries.iter().all(|(h, _)| {
                        h.is_revoked()
                            || h.actions
                                .read_with(cx, |a, cx| !a.is_connected(cx) || a.is_settled())
                    })
                });
                if all_settled {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
            // Phase 2: decide across all hosts before any host discards tabs.
            let approved = cx.update(|cx| Self::decide_close(&entries, &all_handles, cx));
            if approved {
                // Phase 3: dispatch DiscardUntouched to connected non-revoked hosts.
                while Instant::now() < deadline {
                    let all_discarded = cx.update(|cx| {
                        let mut done = true;
                        for (h, _) in &entries {
                            if !h.is_revoked() {
                                done &= h.actions.update(cx, |a, cx| a.send_discard_untouched(cx));
                            }
                        }
                        done
                    });
                    if all_discarded {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
            }
            cx.update(|cx| {
                for (h, _) in &entries {
                    h.actions.update(cx, |a, cx| {
                        a.finish_closing();
                        cx.notify();
                    });
                }
            });
            if approved {
                let _ = handle.update(cx, |_, window, cx| {
                    crate::shell::leave_typed(window, cx);
                    window.remove_window();
                });
            }
        })
        .detach();
        false
    }

    fn decide_close(
        entries: &[(HostHandle, String)],
        notify_handles: &[HostHandle],
        cx: &mut App,
    ) -> bool {
        let mut total_unsaved = 0usize;
        let mut affected = Vec::new();
        let mut any_held = false;
        let mut any_unreachable = false;
        for (h, name) in entries {
            if h.is_revoked() {
                continue;
            }
            let (unsaved, held, connected) = h.actions.read_with(cx, |a, cx| {
                (a.unsaved_count(), a.has_close_hold(), a.is_connected(cx))
            });
            if unsaved > 0 {
                total_unsaved += unsaved;
                affected.push(name.clone());
                if !connected {
                    any_unreachable = true;
                }
            }
            any_held |= held;
        }
        if total_unsaved == 0 || any_held {
            return true;
        }
        let drafts = match total_unsaved {
            1 => "A draft isn't".to_owned(),
            n => format!("{n} drafts aren't"),
        };
        let why = if any_unreachable {
            "saved: unreachable"
        } else {
            "saved yet"
        };
        let hosts = affected.join(", ");
        let msg = format!("{drafts} {why} ({hosts}). Close again to discard, or wait.");
        for h in notify_handles {
            if !h.is_revoked() {
                h.actions
                    .update(cx, |a, cx| a.set_close_hold(Some(msg.clone()), cx));
            }
        }
        crate::app_window::held(cx);
        false
    }
}
