use crate::CancellationToken;
use statusboard_providers::{cancel, transcript::TranscriptStore};
use std::{sync::mpsc, time::Duration};

type Work = Box<dyn FnOnce(&mut TranscriptStore) + Send>;
pub struct ReadJob(CancellationToken);

impl Drop for ReadJob {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Serializes disk-heavy interactive jobs. A view owns its cancellation
/// guard, so changing the query or closing the reader releases stale work.
pub struct ReaderJobs {
    tx: Option<mpsc::Sender<Work>>,
    stopped: mpsc::Receiver<()>,
}

impl Drop for ReaderJobs {
    fn drop(&mut self) {
        self.tx.take();
        // Give the idle store time to close SQLite and release its temp dirs.
        let _ = self.stopped.recv_timeout(Duration::from_millis(100));
    }
}

impl Default for ReaderJobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let (done, stopped) = mpsc::channel();
        std::thread::Builder::new()
            .name("sb-reader".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let mut store = TranscriptStore::default();
                    job(&mut store);
                    while let Ok(job) = rx.recv_timeout(Duration::from_secs(20)) {
                        job(&mut store);
                    }
                }
                let _ = done.send(());
            })
            .expect("start transcript reader");
        Self {
            tx: Some(tx),
            stopped,
        }
    }
}

impl ReaderJobs {
    pub fn submit(&self, job: impl FnOnce(&mut TranscriptStore) + Send + 'static) -> ReadJob {
        let token = CancellationToken::new();
        let guard = ReadJob(token.clone());
        let _ = self.tx.as_ref().unwrap().send(Box::new(move |store| {
            if !token.is_cancelled() {
                cancel::run(Some(&token), || job(store));
            }
        }));
        guard
    }
}

#[test]
fn superseded_reader_job_does_not_start() {
    let jobs = ReaderJobs::default();
    let (tx, rx) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let _first = jobs.submit(move |_| {
        let _ = wait.recv();
    });
    let stale = tx.clone();
    drop(jobs.submit(move |_| {
        let _ = stale.send(1);
    }));
    let _latest = jobs.submit(move |_| {
        let _ = tx.send(2);
    });
    release.send(()).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
}
