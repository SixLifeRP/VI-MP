//! The console, the server's log file and the players' (vimp_client_logs), each written by a thread of its own: a
//! console whose window is being selected in, a slow disk or an antivirus holds that thread, never the sync
//! (docs/SERVER-THREADS.md). A queue that is full loses lines, and says how many.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use vimp_server::disk::Disk;

/// The console's lines for the resources (RegisterConsoleListener, GetConsoleBuffer), until the scripts' thread takes them.
/// With each, whether a console listener is what wrote it: it is not given to them again.
static TO_SCRIPTS: Mutex<VecDeque<(String, bool)>> = Mutex::new(VecDeque::new());
const TO_SCRIPTS_MAX: usize = 2000;

thread_local! {
    /// Console listeners run on this thread now.
    static LISTENING: Cell<bool> = const { Cell::new(false) };
}

enum Job {
    Line(String),
    /// vimp_server_log is known: the folder, the most it may hold and the unix time, or no file.
    Open(Option<(PathBuf, u64, u64)>),
    /// Everything before it was written.
    Flush(Sender<()>),
}

/// Lines that wait for the console at most.
const LINES_MAX: usize = 16_384;
static WRITER: OnceLock<SyncSender<Job>> = OnceLock::new();
static LOST: AtomicU64 = AtomicU64::new(0);
/// What the process waits for before it ends, besides the console.
static FILES: OnceLock<Disk> = OnceLock::new();

/// Starts the thread that writes the server's files; `exit` lets it finish.
pub fn files() -> std::io::Result<Disk> {
    let disk = Disk::start(|e| log(&format!("files: {e} (what changed lasts until the server stops)")))?;
    Ok(FILES.get_or_init(|| disk).clone())
}

fn writer() -> &'static SyncSender<Job> {
    WRITER.get_or_init(|| {
        let (tx, jobs) = sync_channel(LINES_MAX);
        std::thread::Builder::new().name("log".into()).spawn(move || write(jobs)).expect("a thread for the console");
        tx
    })
}

fn stamped(s: &str) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    format!("[{:02}:{:02}:{:02}] {s}", (t / 3600) % 24, (t / 60) % 60, t % 60)
}

/// A line for the console. Never waits.
pub fn log(s: &str) {
    if let Ok(mut q) = TO_SCRIPTS.lock() {
        if q.len() >= TO_SCRIPTS_MAX {
            q.pop_front();
        }
        q.push_back((s.to_string(), LISTENING.get()));
    }
    if writer().try_send(Job::Line(stamped(s))).is_err() {
        LOST.fetch_add(1, Relaxed);
    }
}

/// What `f` logs is said to come from a console listener.
pub fn as_a_listener<T>(f: impl FnOnce() -> T) -> T {
    let before = LISTENING.replace(true);
    let r = f();
    LISTENING.set(before);
    r
}

pub fn take_lines_for_scripts() -> Vec<(String, bool)> {
    TO_SCRIPTS.lock().map(|mut q| std::mem::take(&mut *q).into()).unwrap_or_default()
}

/// After the cfg: the console goes to a file of `dir` too (its folder, the most bytes there, the unix time), or not.
pub fn open(dir: Option<(PathBuf, u64, u64)>) {
    let _ = writer().send(Job::Open(dir));
}

/// Ends the process once the server's files and the lines so far are written, waiting a moment at the most.
pub fn exit(code: i32) -> ! {
    if FILES.get().is_some_and(|f| !f.flush(Duration::from_secs(5))) {
        log("files: the disk does not follow: the last changes may be lost");
    }
    let end = Instant::now() + Duration::from_secs(2);
    let (tx, done) = std::sync::mpsc::channel();
    let mut job = Job::Flush(tx);
    while let Err(TrySendError::Full(j)) = writer().try_send(job) {
        if Instant::now() >= end {
            break;
        }
        job = j;
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = done.recv_timeout(end.saturating_duration_since(Instant::now()));
    std::process::exit(code)
}

fn write(jobs: Receiver<Job>) {
    use std::io::Write;
    let mut file = ConsoleFile { early: Vec::new(), decided: false, file: None, left: 0 };
    // (println! would end this thread when the console is gone, a closed pipe.)
    let print = |l: &str| drop(writeln!(std::io::stdout(), "{l}"));
    let line = |file: &mut ConsoleFile, l: &str| {
        print(l);
        if let Some(m) = file.line(l) {
            print(&stamped(&m));
        }
    };
    for job in jobs {
        match job {
            Job::Line(l) => line(&mut file, &l),
            Job::Open(dir) => {
                if let Some(m) = file.open(dir.as_ref().map(|(d, max, unix)| (d.as_path(), *max, *unix))) {
                    line(&mut file, &stamped(&m));
                }
            }
            Job::Flush(done) => drop(done.send(())),
        }
        let lost = LOST.swap(0, Relaxed);
        if lost > 0 {
            line(&mut file, &stamped(&format!("console: {lost} line(s) lost: whatever shows this console did not take them in time")));
        }
    }
}

/// vimp_server_log: the console also goes to a file, one per start. Lines logged before the cfg was read wait in
/// `early` (up to EARLY_LINES) and go first, so the file has the whole start.
pub struct ConsoleFile {
    pub(crate) early: Vec<String>,
    pub(crate) decided: bool,
    pub(crate) file: Option<std::fs::File>,
    /// Bytes that may still be written before the folder holds vimp_server_log_total_mb.
    pub(crate) left: u64,
}

const EARLY_LINES: usize = 500;

impl ConsoleFile {
    /// Keeps or writes one console line; a line for the console when the file stops (full, or a write failed).
    pub(crate) fn line(&mut self, line: &str) -> Option<String> {
        use std::io::Write;
        if !self.decided {
            if self.early.len() < EARLY_LINES {
                self.early.push(line.to_string());
            }
            return None;
        }
        let f = self.file.as_mut()?;
        let n = line.len() as u64 + 1;
        if n > self.left {
            self.file = None;
            return Some("server log: the folder reached vimp_server_log_total_mb: the rest of this run is not written".into());
        }
        if let Err(e) = writeln!(f, "{line}") {
            self.file = None;
            return Some(format!("server log: cannot write: {e}: the rest of this run is not written"));
        }
        self.left -= n;
        None
    }

    /// After the cfg: the file of this start (when vimp_server_log is on) with the lines kept so far, or none.
    /// Returns what to say on the console.
    pub(crate) fn open(&mut self, dir: Option<(&std::path::Path, u64, u64)>) -> Option<String> {
        use std::io::Write;
        self.decided = true;
        let early = std::mem::take(&mut self.early);
        let (dir, max_total, unix) = dir?;
        let held = dir_size(dir);
        if held >= max_total {
            return Some(format!(
                "server log: {} holds {} MB, vimp_server_log_total_mb {}: this run is not written",
                dir.display(),
                held >> 20,
                max_total >> 20
            ));
        }
        let (y, mo, d, h, mi, s) = vimp_server::utc(unix);
        let path = dir.join(format!("{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}-{s:02}.log"));
        let file = std::fs::create_dir_all(dir).and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(&path));
        match file {
            Ok(mut f) => {
                let mut left = max_total - held;
                for l in &early {
                    let n = l.len() as u64 + 1;
                    if n > left || writeln!(f, "{l}").is_err() {
                        break;
                    }
                    left -= n;
                }
                self.file = Some(f);
                self.left = left;
                Some(format!(
                    "server log: on: this console also goes to {} (UTC name; {} MB there of {}, vimp_server_log_total_mb)",
                    path.display(),
                    held >> 20,
                    max_total >> 20
                ))
            }
            Err(e) => Some(format!("server log: cannot write {}: {e}: the console is not kept", path.display())),
        }
    }
}

/// The bytes of the files in a folder and its folders.
fn dir_size(d: &std::path::Path) -> u64 {
    std::fs::read_dir(d)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => dir_size(&e.path()),
                    Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
                    Err(_) => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

/// vimp_client_logs: appends the players' logs to their files, within the size limits.
pub struct ClientLogs {
    pub dir: std::path::PathBuf,
    max_file: u64,
    max_total: u64,
    pub total: u64,
    sizes: std::collections::HashMap<String, u64>,
    full_said: bool,
}

impl ClientLogs {
    pub fn new(dir: std::path::PathBuf, max_file: u64, max_total: u64) -> Self {
        fn walk(d: &std::path::Path) -> u64 {
            std::fs::read_dir(d)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| match e.file_type() {
                            Ok(t) if t.is_dir() => walk(&e.path()),
                            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
                            Err(_) => 0,
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        let total = walk(&dir);
        ClientLogs { dir, max_file, max_total, total, sizes: Default::default(), full_said: false }
    }

    /// Appends `text` to `file`; a console line when something went wrong or a limit was reached (once).
    pub fn append(&mut self, file: &str, text: &[u8]) -> Option<String> {
        use std::io::Write;
        if self.total + text.len() as u64 > self.max_total {
            if !self.full_said {
                self.full_said = true;
                return Some(format!("client logs: {} holds {} MB, vimp_client_logs_total_mb: no more is written", self.dir.display(), self.total >> 20));
            }
            return None;
        }
        let size = self.sizes.entry(file.to_string()).or_insert(0);
        if *size >= self.max_file {
            return None;
        }
        let path = self.dir.join(file);
        if let Some(d) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(d) {
                return Some(format!("client logs: cannot make {}: {e}", d.display()));
            }
        }
        let mut f = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            Ok(f) => f,
            Err(e) => return Some(format!("client logs: cannot open {}: {e}", path.display())),
        };
        let mut out = text.to_vec();
        if *size + out.len() as u64 >= self.max_file {
            out.extend_from_slice(b"\n# server: this file reached vimp_client_log_max_mb; the rest of this visit is not kept\n");
        }
        if let Err(e) = f.write_all(&out) {
            return Some(format!("client logs: cannot write {}: {e}", path.display()));
        }
        *size += out.len() as u64;
        self.total += out.len() as u64;
        None
    }
}

/// Pieces of players' logs that wait for the disk at most.
const PIECES_MAX: usize = 4096;

/// The thread that writes them: what `Core::take_client_logs` gives goes to `add`, which never waits.
pub struct ClientLogWriter {
    to: SyncSender<(String, Vec<u8>)>,
    lost: u64,
}

impl ClientLogWriter {
    pub fn start(mut logs: ClientLogs) -> std::io::Result<ClientLogWriter> {
        let (to, pieces) = sync_channel::<(String, Vec<u8>)>(PIECES_MAX);
        std::thread::Builder::new().name("disk".into()).spawn(move || {
            for (file, text) in pieces {
                if let Some(l) = logs.append(&file, &text) {
                    log(&l);
                }
            }
        })?;
        Ok(ClientLogWriter { to, lost: 0 })
    }

    pub fn add(&mut self, pieces: Vec<(String, Vec<u8>)>) {
        for p in pieces {
            if self.to.try_send(p).is_err() {
                self.lost += 1;
                if self.lost.is_power_of_two() {
                    log(&format!("client logs: the disk does not follow: {} piece(s) of players' logs lost so far", self.lost));
                }
            }
        }
    }
}
