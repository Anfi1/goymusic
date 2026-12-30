use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};

use iced::futures::channel::mpsc;

pub fn write_json(target: impl io::Write, data: &(impl serde::Serialize + ?Sized)) -> io::Result<()> {
    use io::Write;
    // Без буфера serde_json передает каждую кавычку и запятую отдельным вызовом записи на диск.
    let mut buffer = io::BufWriter::with_capacity(64 * 1024, target);
    serde_json::to_writer(&mut buffer, data)?;
    buffer.flush()
}

pub fn write_json_bounded(
    target: impl io::Write,
    data: &(impl serde::Serialize + ?Sized),
    limit: u64,
    overflow: &'static str,
) -> io::Result<()> {
    write_json(BoundedWriter { target, remaining: limit, overflow }, data)
}

struct BoundedWriter<W> {
    target: W,
    remaining: u64,
    overflow: &'static str,
}

impl<W: io::Write> io::Write for BoundedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.remaining {
            return Err(io::Error::new(io::ErrorKind::InvalidData, self.overflow));
        }
        let written = self.target.write(data)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.target.flush()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind { Queue, History, YoutubeIds, YoutubeLibrary, YoutubeProgress, ImportedLikes, ImportedSoundCloud }

#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: Kind,
    pub error: String,
}

#[derive(Clone, Debug)]
pub enum Completion {
    Failed(Failure),
    HistoryCleared,
}

type WriteJob = Box<dyn FnOnce() -> io::Result<()> + Send>;

#[derive(Default)]
struct Work {
    pending: VecDeque<(Kind, bool, WriteJob)>,
    running: bool,
    closing: bool,
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    changed: Condvar,
}

pub struct Writer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    pub fn start() -> io::Result<(Self, mpsc::UnboundedReceiver<Completion>)> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let (errors, receiver) = mpsc::unbounded();
        let thread = thread::Builder::new().name("profile-writer".into())
            .spawn(move || run(&worker, &errors))?;
        Ok((Self { shared, thread: Some(thread) }, receiver))
    }

    pub fn enqueue(&self, kind: Kind, mut confirm_clear: bool, job: impl FnOnce() -> io::Result<()> + Send + 'static) {
        let mut work = self.shared.work.lock().unwrap();
        // Снимок целиком заменяет предыдущий ожидающий снимок того же файла.
        work.pending.retain(|(queued_kind, confirmation, _)| {
            // Страницы дописывают разные строки. Их нельзя схлопывать как полные снимки.
            if *queued_kind != kind || kind == Kind::YoutubeProgress { return true; }
            confirm_clear |= *confirmation;
            false
        });
        work.pending.push_back((kind, confirm_clear, Box::new(job)));
        self.shared.changed.notify_all();
    }

    pub fn flush(&self) {
        let mut work = self.shared.work.lock().unwrap();
        while work.running || !work.pending.is_empty() {
            work = self.shared.changed.wait(work).unwrap();
        }
    }
}

fn run(shared: &Shared, completions: &mpsc::UnboundedSender<Completion>) {
    loop {
        let (kind, confirm_clear, job) = {
            let mut work = shared.work.lock().unwrap();
            while work.pending.is_empty() && !work.closing {
                work = shared.changed.wait(work).unwrap();
            }
            let Some(job) = work.pending.pop_front() else { return; };
            work.running = true;
            job
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
            .unwrap_or_else(|_| Err(io::Error::other("Profile write failed")));
        match result {
            Err(error) => { let _ = completions.unbounded_send(Completion::Failed(Failure { kind, error: error.to_string() })); }
            Ok(()) if confirm_clear => { let _ = completions.unbounded_send(Completion::HistoryCleared); }
            Ok(()) => {}
        }
        shared.work.lock().unwrap().running = false;
        shared.changed.notify_all();
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.work.lock().unwrap().closing = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_json_writes_are_batched_and_an_unsuccessful_flush_is_not_lost() {
        #[derive(Default)]
        struct Target(usize);
        impl io::Write for Target {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0 += 1;
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("flush"))
            }
        }
        let mut target = Target::default();
        assert!(write_json(&mut target, &vec!["track"; 4400]).is_err());
        assert_eq!(target.0, 1);
    }

    #[test]
    fn bounded_buffer_accepts_exact_size_and_rejects_overflow() {
        let mut bytes = Vec::new();
        write_json_bounded(&mut bytes, &Vec::<u8>::new(), 2, "test overflow").unwrap();
        assert_eq!(bytes, b"[]");
        bytes.clear();
        assert!(write_json_bounded(&mut bytes, &Vec::<u8>::new(), 1, "test overflow").is_err());
        assert!(bytes.is_empty());
    }

    #[test]
    fn latest_snapshots_are_written_in_order_and_flushed() {
        let (writer, _) = Writer::start().unwrap();
        let (started, wait_for_start) = std::sync::mpsc::channel();
        let (release, wait_for_release) = std::sync::mpsc::channel();
        let (writes, trace) = std::sync::mpsc::channel();
        let first = writes.clone();
        writer.enqueue(Kind::History, false, move || {
            started.send(()).unwrap();
            wait_for_release.recv().unwrap();
            first.send("running history").unwrap();
            Ok(())
        });
        wait_for_start.recv().unwrap();
        for (kind, label) in [(Kind::History, "superseded"), (Kind::Queue, "queue"), (Kind::History, "new history")] {
            let writes = writes.clone();
            writer.enqueue(kind, false, move || { writes.send(label).unwrap(); Ok(()) });
        }
        release.send(()).unwrap();
        writer.flush();
        assert_eq!(trace.try_iter().collect::<Vec<_>>(), ["running history", "queue", "new history"]);
    }

    #[test]
    fn dropping_the_writer_drains_pending_jobs() {
        let (writer, _) = Writer::start().unwrap();
        let (write, result) = std::sync::mpsc::channel();
        writer.enqueue(Kind::History, false, move || { write.send(42).unwrap(); Ok(()) });
        drop(writer);
        assert_eq!(result.try_recv(), Ok(42));
    }
}
