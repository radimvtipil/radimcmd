use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Instant;

/// Point-in-time snapshot of a running background filesystem/archive operation.
#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    pub title: String,
    pub current_item: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub items_done: usize,
    pub items_total: usize,
    pub started_at: Instant,
    pub cancelling: bool,
}

impl ProgressSnapshot {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            current_item: String::new(),
            bytes_done: 0,
            bytes_total: 0,
            items_done: 0,
            items_total: 0,
            started_at: Instant::now(),
            cancelling: false,
        }
    }

    /// Completion fraction in `0.0..=1.0`, or `None` when total size/count is unknown.
    pub fn fraction(&self) -> Option<f32> {
        if self.bytes_total > 0 {
            Some((self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0) as f32)
        } else if self.items_total > 0 {
            Some((self.items_done as f64 / self.items_total as f64).clamp(0.0, 1.0) as f32)
        } else {
            None
        }
    }

    /// Average transfer speed in bytes/sec (0 if no bytes have been transferred yet).
    pub fn bytes_per_sec(&self) -> u64 {
        let secs = self.started_at.elapsed().as_secs_f64();
        if secs < 0.05 || self.bytes_done == 0 {
            0
        } else {
            (self.bytes_done as f64 / secs) as u64
        }
    }
}

/// Thread-safe handle passed into long-running core operations to report progress
/// and check for user cancellation.
#[derive(Debug, Clone)]
pub struct ProgressReporter {
    state: Option<Arc<Mutex<ProgressSnapshot>>>,
    cancel: Arc<AtomicBool>,
}

impl ProgressReporter {
    /// No-op reporter used by synchronous/test callers.
    pub fn noop() -> Self {
        Self {
            state: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn new(title: impl Into<String>) -> Self {
        Self {
            state: Some(Arc::new(Mutex::new(ProgressSnapshot::new(title)))),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(lock) = &self.state
            && let Ok(mut s) = lock.lock()
        {
            s.cancelling = true;
        }
    }

    pub fn set_totals(&self, items_total: usize, bytes_total: u64) {
        if let Some(lock) = &self.state
            && let Ok(mut s) = lock.lock()
        {
            s.items_total = items_total;
            s.bytes_total = bytes_total;
        }
    }

    pub fn set_current_item(&self, name: impl Into<String>) {
        if let Some(lock) = &self.state
            && let Ok(mut s) = lock.lock()
        {
            s.current_item = name.into();
        }
    }

    pub fn add_bytes(&self, delta: u64) {
        if delta == 0 {
            return;
        }
        if let Some(lock) = &self.state
            && let Ok(mut s) = lock.lock()
        {
            s.bytes_done = s.bytes_done.saturating_add(delta);
        }
    }

    pub fn inc_items(&self) {
        if let Some(lock) = &self.state
            && let Ok(mut s) = lock.lock()
        {
            s.items_done = s.items_done.saturating_add(1);
        }
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        self.state
            .as_ref()
            .and_then(|lock| lock.lock().ok().map(|s| s.clone()))
            .unwrap_or_else(|| ProgressSnapshot::new(""))
    }
}

/// Handle to an operation executing on a background worker thread.
pub struct BgTask<T> {
    reporter: ProgressReporter,
    rx: mpsc::Receiver<T>,
}

impl<T: Send + 'static> BgTask<T> {
    pub fn spawn<F>(title: impl Into<String>, work: F) -> Self
    where
        F: FnOnce(ProgressReporter) -> T + Send + 'static,
    {
        let reporter = ProgressReporter::new(title);
        let worker_reporter = reporter.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let outcome = work(worker_reporter);
            let _ = tx.send(outcome);
        });
        Self { reporter, rx }
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        self.reporter.snapshot()
    }

    pub fn cancel(&self) {
        self.reporter.request_cancel();
    }

    pub fn try_finish(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}

/// Streaming `Read` adapter that reports read bytes to a `ProgressReporter`
/// and aborts with `ErrorKind::Interrupted` when cancelled.
pub struct ProgressReader<R> {
    inner: R,
    progress: ProgressReporter,
}

impl<R> ProgressReader<R> {
    pub fn new(inner: R, progress: ProgressReporter) -> Self {
        Self { inner, progress }
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation cancelled",
            ));
        }
        let n = self.inner.read(buf)?;
        self.progress.add_bytes(n as u64);
        Ok(n)
    }
}
