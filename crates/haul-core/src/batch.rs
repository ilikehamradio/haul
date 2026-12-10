//! Coalesce job events so a busy job cannot flood a GUI's main thread.
//!
//! Package tools can print thousands of lines and downloads report progress
//! every few kilobytes. Handing each one to the UI thread separately keeps it
//! so busy that the window stops responding. [`batched`] collects events on
//! the worker side instead and hands the front-end one [`Batch`] per tick:
//! all new log lines joined, the latest status, and the latest state of each
//! source. The sink itself only takes a mutex and pushes, so the job is never
//! slowed by the UI.

use crate::model::{Event, Sink, Source, SourceState};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How often batches are delivered.
pub const TICK: Duration = Duration::from_millis(100);

/// Everything that happened since the previous batch.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Batch {
    /// New log lines, in order.
    pub log: Vec<String>,
    /// The latest status, if it changed.
    pub status: Option<(String, Option<f64>)>,
    /// The latest state of each source that changed, in first-seen order.
    pub sources: Vec<(Source, SourceState)>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.log.is_empty() && self.status.is_none() && self.sources.is_empty()
    }

    fn add(&mut self, e: Event) {
        match e {
            Event::Log(l) => self.log.push(l),
            Event::Status { text, fraction } => self.status = Some((text, fraction)),
            Event::Source { source, state } => match self.sources.iter_mut().find(|(s, _)| *s == source) {
                Some(slot) => slot.1 = state,
                None => self.sources.push((source, state)),
            },
        }
    }
}

#[derive(Default)]
struct Shared {
    pending: Batch,
    done: bool,
}

/// Run `job` with a sink whose events reach `deliver` in batches, at most one
/// per [`TICK`], from a separate thread. Everything is delivered before this
/// returns.
pub fn batched<R>(deliver: impl Fn(Batch) + Send + 'static, job: impl FnOnce(Sink) -> R) -> R {
    let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
    let flusher = {
        let shared = shared.clone();
        std::thread::spawn(move || {
            let (lock, cv) = &*shared;
            loop {
                let mut g = lock.lock().unwrap();
                // Sleep a tick unless the job ends first; events alone never wake us.
                if !g.done {
                    g = cv.wait_timeout(g, TICK).unwrap().0;
                }
                let batch = std::mem::take(&mut g.pending);
                let done = g.done;
                drop(g);
                if !batch.is_empty() {
                    deliver(batch);
                }
                if done {
                    break;
                }
            }
        })
    };
    let sink = {
        let shared = shared.clone();
        move |e: Event| shared.0.lock().unwrap().pending.add(e)
    };
    // Finish the flusher even if the job panics, so nothing is lost or leaked.
    struct Finish(Arc<(Mutex<Shared>, Condvar)>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Finish {
        fn drop(&mut self) {
            self.0.0.lock().unwrap_or_else(|e| e.into_inner()).done = true;
            self.0.1.notify_all();
            if let Some(h) = self.1.take() {
                let _ = h.join();
            }
        }
    }
    let _finish = Finish(shared, Some(flusher));
    job(&sink)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_and_delivers_everything() {
        let got = Arc::new(Mutex::new(Vec::<Batch>::new()));
        let g2 = got.clone();
        let r = batched(
            move |b| g2.lock().unwrap().push(b),
            |sink| {
                for i in 0..10_000 {
                    sink(Event::Log(format!("line {i}")));
                    sink(Event::Status { text: format!("s{i}"), fraction: Some(i as f64 / 10_000.0) });
                    sink(Event::Source { source: Source::Flatpak, state: SourceState::Running { text: "x".into(), fraction: None } });
                }
                sink(Event::Source { source: Source::Native, state: SourceState::Skipped });
                sink(Event::Source { source: Source::Flatpak, state: SourceState::Done });
                7
            },
        );
        assert_eq!(r, 7);
        let got = got.lock().unwrap();
        // Far fewer deliveries than events.
        assert!(got.len() < 100, "{} batches", got.len());
        let log: Vec<&String> = got.iter().flat_map(|b| &b.log).collect();
        assert_eq!(log.len(), 10_000);
        assert_eq!(log[0], "line 0");
        assert_eq!(log[9_999], "line 9999");
        let last = got.last().unwrap();
        assert_eq!(last.status.as_ref().unwrap().0, "s9999");
        let flatpak = got.iter().rev().find_map(|b| b.sources.iter().find(|(s, _)| *s == Source::Flatpak)).unwrap();
        assert_eq!(flatpak.1, SourceState::Done);
    }

    #[test]
    fn quick_job_still_delivers() {
        let got = Arc::new(Mutex::new(Vec::<Batch>::new()));
        let g2 = got.clone();
        let start = std::time::Instant::now();
        batched(move |b| g2.lock().unwrap().push(b), |sink| sink(Event::Log("hi".into())));
        // Does not wait out a whole tick once the job is done.
        assert!(start.elapsed() < TICK);
        assert_eq!(got.lock().unwrap().iter().flat_map(|b| &b.log).count(), 1);
    }
}
