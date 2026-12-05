//! Latest-wins colour buffer for one node, with a per-light rate limit.
//!
//! OpenRGB effects push colours at 30-60 fps from their own threads. `submit` only remembers the
//! newest colour per light and wakes the node's connection task; `take_due` hands out at most
//! one colour per light per interval and drops colours the light already shows. `observe` feeds
//! back what the node reports, so a change made elsewhere (Home Assistant, a button) makes the
//! next OpenRGB colour go out even if OpenRGB repeats itself. Thread-safe.

use openrgb_plugin::Color;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use tokio::sync::Notify;

/// Reported colours within this distance per channel count as "what we sent" (the node
/// stores floats and rounds).
const TOLERANCE: u8 = 2;

#[derive(Default)]
struct Slot {
    pending: Option<Color>,
    last_sent: Option<Color>,
    last_sent_ms: Option<u64>,
}

pub struct ColorQueue {
    slots: Mutex<HashMap<u32, Slot>>,
    wake: Notify,
    epoch: Instant,
}

impl Default for ColorQueue {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            epoch: Instant::now(),
        }
    }
}

fn near(a: Color, b: Color) -> bool {
    a.r.abs_diff(b.r) <= TOLERANCE
        && a.g.abs_diff(b.g) <= TOLERANCE
        && a.b.abs_diff(b.b) <= TOLERANCE
}

impl ColorQueue {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Slot>> {
        // Every update is a single assignment, so the data stays consistent after a panic.
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Milliseconds since the queue was created; the time base of the `*_at` methods.
    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Resolves after the next [`ColorQueue::submit`] (or immediately if one happened since the
    /// last wait).
    pub async fn submitted(&self) {
        self.wake.notified().await;
    }

    pub fn submit(&self, entity_key: u32, color: Color) {
        {
            let mut slots = self.lock();
            let slot = slots.entry(entity_key).or_default();
            if slot.last_sent == Some(color) {
                slot.pending = None; // back to what the light already shows
                return;
            }
            slot.pending = Some(color);
        }
        self.wake.notify_one();
    }

    /// Colours whose light has not been sent anything for `interval_ms`, as of `now_ms`.
    pub fn take_due_at(&self, now_ms: u64, interval_ms: u64) -> Vec<(u32, Color)> {
        let mut due = Vec::new();
        for (key, slot) in self.lock().iter_mut() {
            if slot
                .last_sent_ms
                .is_some_and(|t| now_ms.saturating_sub(t) < interval_ms)
            {
                continue;
            }
            if let Some(color) = slot.pending.take() {
                due.push((*key, color));
                slot.last_sent = Some(color);
                slot.last_sent_ms = Some(now_ms);
            }
        }
        due.sort_unstable_by_key(|(key, _)| *key);
        due
    }

    /// When the earliest pending colour becomes due, or `None` if nothing is pending.
    pub fn next_due_at(&self, interval_ms: u64) -> Option<u64> {
        self.lock()
            .values()
            .filter(|s| s.pending.is_some())
            .map(|s| s.last_sent_ms.map_or(0, |t| t.saturating_add(interval_ms)))
            .min()
    }

    /// The node reports `color` for a light. Anything other than what was sent last means the
    /// light was changed elsewhere, so the next colour from OpenRGB must go out.
    pub fn observe(&self, entity_key: u32, color: Color) {
        if let Some(slot) = self.lock().get_mut(&entity_key)
            && slot.last_sent.is_some_and(|sent| !near(sent, color))
        {
            slot.last_sent = None;
        }
    }

    /// Forgets what was sent (new connection: the node may show anything), keeping pending
    /// colours.
    pub fn reset_sent(&self) {
        for slot in self.lock().values_mut() {
            slot.last_sent = None;
            slot.last_sent_ms = None;
        }
    }

    #[cfg(test)]
    fn has_pending(&self) -> bool {
        self.lock().values().any(|s| s.pending.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    const RED: Color = Color::new(255, 0, 0);
    const BLUE: Color = Color::new(0, 0, 255);

    #[test]
    fn first_colour_is_due_immediately() {
        let q = ColorQueue::default();
        assert_eq!(q.next_due_at(50), None);
        q.submit(1, RED);
        assert_eq!(q.next_due_at(50), Some(0));
        assert_eq!(q.take_due_at(0, 50), vec![(1, RED)]);
        assert_eq!(q.next_due_at(50), None);
    }

    #[test]
    fn latest_wins_within_interval() {
        let q = ColorQueue::default();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(1000, 50).len(), 1);
        q.submit(1, Color::new(1, 1, 1));
        q.submit(1, BLUE);
        assert_eq!(q.next_due_at(50), Some(1050));
        assert!(
            q.take_due_at(1020, 50).is_empty(),
            "still inside the interval"
        );
        assert_eq!(q.take_due_at(1050, 50), vec![(1, BLUE)], "only the newest");
    }

    #[test]
    fn lights_are_independent() {
        let q = ColorQueue::default();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(0, 50).len(), 1);
        q.submit(1, BLUE);
        q.submit(2, BLUE);
        assert_eq!(q.take_due_at(10, 50), vec![(2, BLUE)]);
        assert_eq!(q.next_due_at(50), Some(50));
    }

    #[test]
    fn repeats_and_flicker_back_are_dropped() {
        let q = ColorQueue::default();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(0, 50).len(), 1);
        q.submit(1, RED);
        assert!(!q.has_pending());
        q.submit(1, BLUE); // flicker away ...
        q.submit(1, RED); // ... and back before it was sent
        assert_eq!(q.take_due_at(10_000, 50), vec![]);
    }

    #[test]
    fn own_echo_keeps_dedupe_but_outside_change_resends() {
        let q = ColorQueue::default();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(0, 50).len(), 1);
        q.observe(1, Color::new(254, 1, 0)); // our own command, rounded by the node
        q.submit(1, RED);
        assert!(!q.has_pending(), "echo did not invalidate");

        q.observe(1, BLUE); // changed in Home Assistant
        q.submit(1, RED);
        assert_eq!(q.take_due_at(100, 50), vec![(1, RED)]);
        q.observe(99, BLUE); // unknown light: ignored
    }

    #[test]
    fn reset_sent_resends_and_drops_rate_limit() {
        let q = ColorQueue::default();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(1000, 50).len(), 1);
        q.reset_sent();
        q.submit(1, RED);
        assert_eq!(q.take_due_at(1001, 50), vec![(1, RED)]);
    }

    #[tokio::test]
    async fn submit_wakes_the_waiter() {
        let q = Arc::new(ColorQueue::default());
        let waiter = {
            let q = q.clone();
            tokio::spawn(async move { q.submitted().await })
        };
        tokio::task::yield_now().await;
        q.submit(3, RED);
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        // A repeat of the last sent colour needs no wake-up, but a stored permit is harmless.
        assert!(q.now_ms() < 60_000);
    }

    #[test]
    fn concurrent_submits_are_safe() {
        let q = Arc::new(ColorQueue::default());
        let threads: Vec<_> = (0..4u32)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for i in 0..2000u32 {
                        q.submit(t, Color::new(u8::try_from(i % 256).unwrap(), 0, 0));
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(q.take_due_at(0, 50).len(), 4);
    }
}
