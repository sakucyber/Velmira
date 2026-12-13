//! A single read-only worker serves foreground searches first, then builds
//! missing filters when idle. The caller only enqueues book identifiers.
//! A later query supersedes the current scan and interrupts cache building.
use super::{database, packed, Command, Event, Result};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use rusqlite::{Connection, OpenFlags};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

enum Work {
    Search(Command),
    Warm(String),
}
type Request = (usize, Work);

pub(super) struct Worker {
    generation: Arc<AtomicUsize>,
    pending: Sender<Request>,
    queue: Receiver<Request>,
}

fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.execute_batch("PRAGMA cache_size=-1024; PRAGMA mmap_size=0; PRAGMA trusted_schema=OFF;")?;
    Ok(db)
}

impl Worker {
    pub fn spawn(
        path: PathBuf,
        out: Sender<Event>,
        wake: Arc<impl Fn() + Send + Sync + 'static>,
    ) -> std::io::Result<Self> {
        let (pending, queue) = bounded::<Request>(1);
        let requests = queue.clone();
        let generation = Arc::new(AtomicUsize::new(0));
        let latest = generation.clone();
        thread::Builder::new()
            .name("velmira-txt-search".into())
            .spawn(move || {
                let mut next = requests.recv().ok();
                while let Some((seq, request)) = next.take() {
                    let cancelled = || latest.load(Ordering::Acquire) != seq;
                    if cancelled() {
                        next = requests.recv().ok();
                        continue;
                    }
                    let book = match request {
                        Work::Warm(id) => id,
                        Work::Search(Command::Search {
                            book_id,
                            query,
                            chapter,
                            limit,
                        }) => {
                            let result = reader(&path)
                                .and_then(|db| {
                                    database::search_until(
                                        &db, &book_id, chapter, &query, limit, cancelled,
                                    )
                                })
                                .map(|hits| Event::SearchResults {
                                    book_id: book_id.clone(),
                                    query,
                                    hits,
                                })
                                .unwrap_or_else(|error| Event::Error {
                                    operation: "search",
                                    message: error.to_string(),
                                });
                            if !cancelled() {
                                if out.send(result).is_err() {
                                    break;
                                }
                                wake();
                            }
                            book_id
                        }
                        Work::Search(_) => unreachable!(),
                    };
                    // Let the first frame and rapid typing take priority.
                    next = match requests.recv_timeout(Duration::from_millis(180)) {
                        Ok(request) => Some(request),
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            if !cancelled() {
                                if let Ok(db) = reader(&path) {
                                    // Cache failure is always recoverable by exact search.
                                    let _ = packed::index::warm(&db, &book, cancelled);
                                }
                            }
                            requests.recv().ok()
                        }
                    };
                }
            })?;
        Ok(Self {
            generation,
            pending,
            queue,
        })
    }

    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _ = self.queue.try_recv();
    }

    pub fn warm(&self, book_id: String) {
        let sequence = self.generation.load(Ordering::Acquire);
        // A speculative build must never evict a pending foreground query.
        let _ = self.pending.try_send((sequence, Work::Warm(book_id)));
    }

    pub fn submit(&self, command: Command) {
        self.cancel();
        let sequence = self.generation.load(Ordering::Acquire);
        let _ = self.pending.try_send((sequence, Work::Search(command)));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
    }
}
