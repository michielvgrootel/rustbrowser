//! `setTimeout` / `setInterval` — the engine's clock.
//!
//! The shell calls [`EngineBackend::pump`](frits_core::engine::EngineBackend::pump)
//! from a timer and the engine must not block inside it, so nothing here sleeps:
//! a task carries the instant it is due, and [`Timers::due`] hands out the ones
//! that have come due as of the instant it is given. Between two pumps nothing
//! runs, which is exactly what a page expects of a browser that is not being
//! painted — and why [`Timers::next_deadline`] exists, so the shell can sleep for
//! as long as it is allowed to rather than spin.
//!
//! The unit of work is a [`Task`]. A `Rust` task is a closure the engine
//! scheduled for itself (`fetch` resolutions, coalesced repaints, and every test
//! in this file); a `Js` task is source to evaluate, which is what
//! `setTimeout("…")` and the `frits-js` realm will schedule once the realm is
//! wired in. Both come due the same way and fire in the same pass.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// What fires when a timer comes due.
#[derive(Clone)]
pub enum Task {
    /// Source for the page realm to evaluate.
    Js(String),
    /// Work the engine scheduled for itself. `Send + Sync` because a task
    /// armed on the pump thread may be fired from any thread later.
    Rust(Arc<dyn Fn() + Send + Sync>),
}

impl std::fmt::Debug for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Task::Js(src) => write!(f, "Js({} bytes)", src.len()),
            Task::Rust(_) => f.write_str("Rust(…)"),
        }
    }
}

impl Task {
    /// A closure the engine runs itself.
    pub fn rust(f: impl Fn() + Send + Sync + 'static) -> Task {
        Task::Rust(Arc::new(f))
    }

    /// Run it. A `Js` task is inert until `frits-js` is linked in: the engine
    /// decides what to report, and this stays honest by doing nothing.
    pub fn run(&self) {
        if let Task::Rust(f) = self {
            f();
        }
    }
}

#[derive(Debug)]
struct Timer {
    id: u32,
    due: Instant,
    /// `Some` for `setInterval`: the task is re-armed by this much each time it
    /// fires instead of being dropped.
    every: Option<Duration>,
    task: Task,
    /// Cancelled but not yet removed — see [`Timers::cancel`].
    dead: bool,
}

/// The timer list of one engine. Ordering is by insertion, not by deadline: a
/// page keeps a handful of live timers and the list is scanned on every pump, so
/// a scan beats a heap at this size and keeps `cancel` simple.
#[derive(Debug, Default)]
pub struct Timers {
    next_id: u32,
    timers: Vec<Timer>,
}

impl Timers {
    pub fn new() -> Timers {
        Timers::default()
    }

    /// `setTimeout`: fire once, `delay` after `now`. Returns the id to cancel by.
    pub fn timeout(&mut self, now: Instant, delay: Duration, task: Task) -> u32 {
        self.insert(now + delay, None, task)
    }

    /// `setInterval`: fire every `period`, first time at `now + period`.
    pub fn interval(&mut self, now: Instant, period: Duration, task: Task) -> u32 {
        self.insert(
            now + period,
            Some(period.max(Duration::from_micros(1))),
            task,
        )
    }

    fn insert(&mut self, due: Instant, every: Option<Duration>, task: Task) -> u32 {
        // Bumped before being handed out: the first id is 1 and every id after it
        // is new, so an id a page stored and clears later can never point at
        // somebody else's timer.
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.timers.push(Timer {
            id,
            due,
            every,
            task,
            dead: false,
        });
        id
    }

    /// `clearTimeout` / `clearInterval`.
    ///
    /// Marks the timer dead rather than removing it, so an id already handed to a
    /// page cannot be reused by a later `setTimeout` while its entry is still in
    /// the list — the bug that makes a cleared timer fire someone else's task.
    pub fn cancel(&mut self, id: u32) -> bool {
        match self.timers.iter_mut().find(|t| t.id == id && !t.dead) {
            Some(t) => {
                t.dead = true;
                true
            }
            None => false,
        }
    }

    /// Pop everything due at or before `now`, earliest deadline first, re-arming
    /// intervals. Cancelled timers are dropped here rather than returned.
    pub fn due(&mut self, now: Instant, out: &mut Vec<(u32, Task)>) {
        self.timers.retain(|t| !t.dead);
        let mut fired: Vec<usize> = (0..self.timers.len())
            .filter(|&i| self.timers[i].due <= now)
            .collect();
        if fired.is_empty() {
            return;
        }
        // A `setInterval` armed while the clock was behind must not stampede:
        // earliest deadline first keeps the order the page queued them in.
        fired.sort_by_key(|&i| self.timers[i].due);
        for &i in &fired {
            let t = &mut self.timers[i];
            out.push((t.id, t.task.clone()));
            match t.every {
                Some(p) => t.due = (t.due + p).max(now),
                None => t.dead = true,
            }
        }
        self.timers.retain(|t| !t.dead);
    }

    /// The soonest deadline, so the shell knows how long it may sleep.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.timers.iter().filter(|t| !t.dead).map(|t| t.due).min()
    }

    pub fn len(&self) -> usize {
        self.timers.iter().filter(|t| !t.dead).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether any live timer will come back after firing.
    pub(crate) fn has_interval(&self) -> bool {
        self.timers.iter().any(|t| !t.dead && t.every.is_some())
    }

    /// Drop every timer — what a navigation does to the old page's timers.
    pub fn clear(&mut self) {
        self.timers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_fires_once_and_only_after_its_deadline() {
        let t0 = Instant::now();
        let mut t = Timers::new();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        t.timeout(
            t0,
            Duration::from_millis(50),
            Task::rust(move || {
                h.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }),
        );
        let mut out = Vec::new();
        t.due(t0 + Duration::from_millis(49), &mut out);
        assert!(out.is_empty(), "not due yet");
        t.due(t0 + Duration::from_millis(50), &mut out);
        assert_eq!(out.len(), 1);
        for (_, task) in &out {
            task.run();
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 1);
        out.clear();
        t.due(t0 + Duration::from_secs(9), &mut out);
        assert!(out.is_empty(), "a timeout is one-shot");
        assert!(t.is_empty());
    }

    #[test]
    fn an_interval_rearms_and_does_not_stampede() {
        let t0 = Instant::now();
        let mut t = Timers::new();
        t.interval(t0, Duration::from_millis(10), Task::Js("tick()".into()));
        let mut out = Vec::new();
        // One long stall: the clock jumps a whole second ahead.
        t.due(t0 + Duration::from_secs(1), &mut out);
        assert_eq!(out.len(), 1, "one catch-up, not one hundred");
        assert!(matches!(out[0].1, Task::Js(_)));
        out.clear();
        t.due(t0 + Duration::from_millis(10_010), &mut out);
        assert_eq!(out.len(), 1, "and it is still armed");
    }

    #[test]
    fn cancel_kills_the_right_timer_and_never_another() {
        let t0 = Instant::now();
        let mut t = Timers::new();
        let a = t.timeout(t0, Duration::from_millis(10), Task::Js("a()".into()));
        let b = t.timeout(t0, Duration::from_millis(10), Task::Js("b()".into()));
        assert!(t.cancel(a));
        assert!(
            !t.cancel(a),
            "cancelling twice is not an error the second time"
        );
        let mut out = Vec::new();
        t.due(t0 + Duration::from_millis(20), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, b, "only the survivor fires");
        assert!(
            !t.cancel(b + 1000),
            "an id never handed out is not cancellable"
        );
    }

    #[test]
    fn due_orders_by_deadline_and_the_next_deadline_leads_the_shell_to_sleep() {
        let t0 = Instant::now();
        let mut t = Timers::new();
        t.timeout(t0, Duration::from_millis(90), Task::Js("late()".into()));
        t.timeout(t0, Duration::from_millis(10), Task::Js("soon()".into()));
        assert_eq!(t.next_deadline(), Some(t0 + Duration::from_millis(10)));
        let mut out = Vec::new();
        t.due(t0 + Duration::from_millis(100), &mut out);
        let src: Vec<String> = out
            .iter()
            .map(|(_, tk)| match tk {
                Task::Js(s) => s.clone(),
                Task::Rust(_) => unreachable!(),
            })
            .collect();
        assert_eq!(
            src,
            vec!["soon()", "late()"],
            "insertion order must not decide"
        );
        assert_eq!(t.next_deadline(), None);
        t.clear();
        assert_eq!(t.len(), 0);
    }
}
