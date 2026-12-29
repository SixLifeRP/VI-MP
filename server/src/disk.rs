//! The files the server keeps (bans.json, player-ids.txt, server-keys.txt, recordings), written by a thread of their own:
//! a slow disk or an antivirus holds that thread, never the sync (docs/SERVER-THREADS.md).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, SendError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

type Job = Box<dyn FnOnce() -> Result<(), String> + Send>;

enum Todo {
    Do(Job),
    /// Everything before it was done.
    Flush(Sender<()>),
}

/// Where writes go: to the thread, in the order they are given, or, by default (the tests), done at once by whoever asks.
#[derive(Clone, Debug, Default)]
pub struct Disk(Option<Sender<Todo>>);

impl Disk {
    /// Starts the thread. `failed` gets what could not be written, on that thread.
    pub fn start(failed: impl Fn(String) + Send + 'static) -> io::Result<Disk> {
        let (to, todo) = channel();
        std::thread::Builder::new().name("files".into()).spawn(move || {
            for t in todo {
                match t {
                    Todo::Do(job) => {
                        if let Err(e) = job() {
                            failed(e);
                        }
                    }
                    Todo::Flush(done) => drop(done.send(())),
                }
            }
        })?;
        Ok(Disk(Some(to)))
    }

    /// Never waits when there is a thread; an error is then `failed`'s, not the caller's.
    pub fn run(&self, job: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
        let Some(to) = &self.0 else { return job() };
        match to.send(Todo::Do(Box::new(job))) {
            Err(SendError(Todo::Do(job))) => job(), // the thread is gone: better late than lost
            _ => Ok(()),
        }
    }

    /// Waits until what was given so far is written, `most` at the most. Whether it was.
    pub fn flush(&self, most: Duration) -> bool {
        let Some(to) = &self.0 else { return true };
        let (tx, done) = channel();
        to.send(Todo::Flush(tx)).is_ok() && done.recv_timeout(most).is_ok()
    }
}

/// A text file written again whole at each change. Its text lives with the writes, so that adding a line costs the
/// caller that line, however long the file is.
#[derive(Clone, Debug)]
pub struct Kept {
    path: PathBuf,
    failed: fn(&Path, &io::Error) -> String,
    disk: Disk,
    held: Arc<Held>,
}

#[derive(Debug)]
struct Held {
    text: Mutex<String>,
    /// Changes not yet done.
    waiting: AtomicUsize,
}

impl Kept {
    /// `text`: what the file has now, as this server writes it. `failed` words an error.
    pub fn new(path: &Path, text: String, failed: fn(&Path, &io::Error) -> String) -> Kept {
        let held = Arc::new(Held { text: Mutex::new(text), waiting: AtomicUsize::new(0) });
        Kept { path: path.to_path_buf(), failed, disk: Disk::default(), held }
    }

    pub fn set_disk(&mut self, disk: &Disk) {
        self.disk = disk.clone();
    }

    /// The file with `text` at its end.
    pub fn add(&self, text: String) -> Result<(), String> {
        self.change(move |all| all.push_str(&text))
    }

    /// The file with `text` instead of what it has.
    pub fn replace(&self, text: String) -> Result<(), String> {
        self.change(move |all| *all = text)
    }

    fn change(&self, change: impl FnOnce(&mut String) + Send + 'static) -> Result<(), String> {
        self.held.waiting.fetch_add(1, Relaxed);
        let (path, failed, held) = (self.path.clone(), self.failed, self.held.clone());
        self.disk.run(move || {
            let mut text = held.text.lock().unwrap_or_else(PoisonError::into_inner);
            change(&mut text);
            // Another change waits already: it writes both (many players who join at once).
            if held.waiting.fetch_sub(1, Relaxed) > 1 {
                return Ok(());
            }
            replace_file(&path, &text).map_err(|e| failed(&path, &e))
        })
    }
}

/// Puts `text` in `path` in one step: a crash leaves either the old file or the new one, never a part.
fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    let mut beside = OsString::from(path);
    beside.push(".tmp");
    let beside = PathBuf::from(beside);
    let mut file = File::create(&beside)?;
    let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
    // Windows doesn't rename a file that is open.
    drop(file);
    written.and_then(|()| fs::rename(&beside, path)).inspect_err(|_| {
        // Only tidying up: the error worth telling is the first one.
        let _ = fs::remove_file(&beside);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn folder(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-disk-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn words(path: &Path, e: &io::Error) -> String {
        format!("{}: {e}", path.display())
    }

    #[test]
    fn who_changes_a_file_does_not_wait_and_nothing_is_lost() {
        let dir = folder("order");
        let path = dir.join("a.txt");
        let disk = Disk::start(|e| panic!("{e}")).unwrap();
        let mut file = Kept::new(&path, "0\n".into(), words);
        file.set_disk(&disk);
        // The disk hangs.
        let (go, wait) = channel::<()>();
        disk.run(move || wait.recv().map_err(|e| e.to_string())).unwrap();
        let t = Instant::now();
        for i in 1..=200 {
            file.add(format!("{i}\n")).unwrap();
        }
        assert!(!disk.flush(Duration::from_millis(50)) && !path.exists());
        assert!(t.elapsed() < Duration::from_secs(2));
        go.send(()).unwrap();
        assert!(disk.flush(Duration::from_secs(10)));
        assert_eq!(fs::read_to_string(&path).unwrap(), (0..=200).map(|i| format!("{i}\n")).collect::<String>());
        file.replace("new\n".into()).unwrap();
        assert!(disk.flush(Duration::from_secs(10)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary file stays");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_cannot_be_written_is_said_and_goes_with_the_next_change() {
        let dir = folder("fails");
        let path = dir.join("gone").join("a.txt");
        let (tx, said) = channel();
        let disk = Disk::start(move |e| drop(tx.send(e))).unwrap();
        let mut file = Kept::new(&path, String::new(), words);
        file.set_disk(&disk);
        file.add("one\n".into()).unwrap();
        assert!(disk.flush(Duration::from_secs(10)));
        assert!(said.try_recv().unwrap().contains("a.txt"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        file.add("two\n".into()).unwrap();
        assert!(disk.flush(Duration::from_secs(10)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        assert!(said.try_recv().is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
