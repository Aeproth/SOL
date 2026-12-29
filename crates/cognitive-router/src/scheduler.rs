//! Linger-inspired Priority Model Scheduler:
//! Ensures interactive voice/text chat ALWAYS preempts background AlterEgo tasks, Wiki updates, and Dreaming.
//! Preserves soft-limit interactive reserve (`max(1, hard - 1)`) and supports PolyStrata `GET /v1/status` slot probing.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModelPriority {
    Interactive = 0, // Human chat/voice/barge-in/approvals (always admitted first!)
    Proactive = 1,   // Due reminders & urgent wakes
    TaskAlterEgo = 2, // Delegated background AlterEgo tasks & team.md workers
    Background = 3,  // Wiki refresh, Agent Memory consolidation, Dreaming
}

struct Waiter {
    id: u64,
    priority: ModelPriority,
}

struct SchedulerState {
    hard_limit: usize,
    active: usize,
    next_id: u64,
    queue: VecDeque<Waiter>,
    last_interactive_end: Option<Instant>,
    local_warm_hold: Duration,
}

pub struct ModelScheduler {
    state: Mutex<SchedulerState>,
    notify: Notify,
}

pub struct ModelLease {
    scheduler: Arc<ModelScheduler>,
    priority: ModelPriority,
}

impl Drop for ModelLease {
    fn drop(&mut self) {
        let mut st = self.scheduler.state.lock();
        st.active = st.active.saturating_sub(1);
        if self.priority == ModelPriority::Interactive && !st.local_warm_hold.is_zero() {
            st.last_interactive_end = Some(Instant::now());
        }
        drop(st);
        self.scheduler.notify.notify_waiters();
    }
}

impl ModelScheduler {
    pub fn new(hard_limit: usize, local_warm_hold_secs: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SchedulerState {
                hard_limit: hard_limit.max(1),
                active: 0,
                next_id: 1,
                queue: VecDeque::new(),
                last_interactive_end: None,
                local_warm_hold: Duration::from_secs(local_warm_hold_secs),
            }),
            notify: Notify::new(),
        })
    }

    pub fn set_hard_limit(&self, limit: usize) {
        let mut st = self.state.lock();
        st.hard_limit = limit.max(1);
        drop(st);
        self.notify.notify_waiters();
    }

    pub fn stats(&self) -> (usize, usize, usize) {
        let st = self.state.lock();
        (st.active, st.hard_limit, st.queue.len())
    }

    /// Probes a local PolyStrata/llama.cpp server (`GET /v1/status`) within 300 ms to learn serving slots.
    pub async fn probe_polystrata_slots(http: &reqwest::Client, base_url: &str) -> Option<usize> {
        let base = base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        let url = format!("{base}/v1/status");
        let resp = http
            .get(&url)
            .timeout(Duration::from_millis(300))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let v: serde_json::Value = resp.json().await.ok()?;
        v.get("slots")
            .or_else(|| v.get("max_concurrency"))
            .or_else(|| v.get("total_slots"))
            .and_then(|n| n.as_u64())
            .map(|n| (n as usize).clamp(1, 32))
    }

    pub async fn acquire(self: &Arc<Self>, priority: ModelPriority) -> ModelLease {
        /// RAII cancellation guard: removes waiter from `queue` if `acquire()` future is dropped/cancelled!
        struct QueueGuard {
            scheduler: Arc<ModelScheduler>,
            id: u64,
            disarmed: bool,
        }
        impl Drop for QueueGuard {
            fn drop(&mut self) {
                if !self.disarmed {
                    let mut st = self.scheduler.state.lock();
                    st.queue.retain(|w| w.id != self.id);
                    drop(st);
                    self.scheduler.notify.notify_waiters();
                }
            }
        }

        let my_id = {
            let mut st = self.state.lock();
            let id = st.next_id;
            st.next_id += 1;
            let pos = st
                .queue
                .iter()
                .position(|w| w.priority > priority)
                .unwrap_or(st.queue.len());
            st.queue.insert(pos, Waiter { id, priority });
            id
        };
        let mut guard = QueueGuard {
            scheduler: self.clone(),
            id: my_id,
            disarmed: false,
        };

        loop {
            // Pin & enable Notified BEFORE unlocking `state` so notify_waiters() can NEVER be lost!
            let notified = self.notify.notified();
            tokio::pin!(notified);
            let mut sleep_for: Option<Duration> = None;
            {
                let mut st = self.state.lock();
                let is_head = st.queue.front().is_some_and(|w| w.id == my_id);
                let cap = if priority <= ModelPriority::Proactive {
                    st.hard_limit
                } else {
                    (st.hard_limit.saturating_sub(1)).max(1)
                };

                let warm_blocked = priority >= ModelPriority::TaskAlterEgo
                    && st.hard_limit == 1
                    && !st.local_warm_hold.is_zero()
                    && st.last_interactive_end.is_some_and(|t| t.elapsed() < st.local_warm_hold);

                if warm_blocked {
                    if let Some(t) = st.last_interactive_end {
                        sleep_for = st.local_warm_hold.checked_sub(t.elapsed());
                    }
                    notified.as_mut().enable();
                } else if is_head && st.active < cap {
                    st.queue.pop_front();
                    st.active += 1;
                    guard.disarmed = true;
                    let wake_next = !st.queue.is_empty() && st.active < st.hard_limit;
                    drop(st);
                    if wake_next {
                        self.notify.notify_waiters();
                    }
                    return ModelLease {
                        scheduler: self.clone(),
                        priority,
                    };
                } else {
                    notified.as_mut().enable();
                }
            }
            if let Some(dur) = sleep_for {
                tokio::select! {
                    _ = tokio::time::sleep(dur.min(Duration::from_millis(250))) => {}
                    _ = &mut notified => {}
                }
            } else {
                notified.await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interactive_priority_jumps_ahead_of_background_waiters() {
        let sched = ModelScheduler::new(1, 0);
        let holder = sched.acquire(ModelPriority::Interactive).await;

        let order = Arc::new(Mutex::new(Vec::new()));
        let s1 = sched.clone();
        let o1 = order.clone();
        let bg = tokio::spawn(async move {
            let _l = s1.acquire(ModelPriority::Background).await;
            o1.lock().push("bg");
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        let s2 = sched.clone();
        let o2 = order.clone();
        let fg = tokio::spawn(async move {
            let _l = s2.acquire(ModelPriority::Interactive).await;
            o2.lock().push("fg");
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        drop(holder);
        let _ = tokio::join!(bg, fg);
        assert_eq!(*order.lock(), vec!["fg", "bg"]);
    }

    #[tokio::test]
    async fn cancelled_head_waiter_does_not_deadlock_next_waiter() {
        let sched = ModelScheduler::new(1, 0);
        let holder = sched.acquire(ModelPriority::Interactive).await;

        let s1 = sched.clone();
        let cancelled = tokio::spawn(async move {
            let _l = s1.acquire(ModelPriority::Interactive).await;
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        let s2 = sched.clone();
        let second = tokio::spawn(async move {
            let _l = s2.acquire(ModelPriority::Background).await;
            "acquired"
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        cancelled.abort();
        let _ = cancelled.await;
        drop(holder);

        let res = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .expect("second waiter must not deadlock")
            .unwrap();
        assert_eq!(res, "acquired");
    }

    #[tokio::test]
    async fn cascading_pop_wakes_second_waiter_when_multiple_slots_free() {
        let sched = ModelScheduler::new(4, 0);
        let h1 = sched.acquire(ModelPriority::Interactive).await;
        let h2 = sched.acquire(ModelPriority::Interactive).await;
        let h3 = sched.acquire(ModelPriority::Interactive).await;
        let h4 = sched.acquire(ModelPriority::Interactive).await;

        let s1 = sched.clone();
        let w1 = tokio::spawn(async move {
            let _l = s1.acquire(ModelPriority::Interactive).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let s2 = sched.clone();
        let w2 = tokio::spawn(async move {
            let _l = s2.acquire(ModelPriority::Interactive).await;
            "w2_ok"
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        drop(h1);
        drop(h2);
        let r2 = tokio::time::timeout(Duration::from_millis(150), w2)
            .await
            .expect("w2 must wake immediately on second free slot")
            .unwrap();
        assert_eq!(r2, "w2_ok");
        drop(h3);
        drop(h4);
        let _ = w1.await;
    }
}
