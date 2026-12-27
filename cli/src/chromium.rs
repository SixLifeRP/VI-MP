//! Chromium (CEF), the only thing servers' pages are shown with: about 430 MB that change only when VI:MP moves to
//! another Chromium. So a release carries it in a zip of its own (190 MB), and VI:MP looks at its copy file by file
//! and downloads only the ones that are missing or are not what they should be, before a game starts. As FiveM does it.
//!
//! `nui-cef\chromium.txt` comes with every release: the Chromium VI:MP's own two DLLs beside it were built for, its
//! zip, and each file with its size and SHA-256 and where it is in that zip (tools/chromium_index.py). A file is asked
//! for by its bytes of the zip (an HTTP range), so a release's one zip is all the server needs to have.
//! `nui-cef\chromium-installed.txt` is written last, once every file is in place: the version in its first line, which
//! the client reads (client/nui.cpp), then what each file was like when it was checked, so that only one that has
//! changed since is read whole again.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::update::{self, REPO};

pub const FOLDER: &str = "nui-cef";
const WANTED: &str = "chromium.txt";
const INSTALLED: &str = "chromium-installed.txt";
/// Times in a row that the connection may bring nothing.
const TRIES: u32 = 4;
/// Files this close in the zip come with one request, what is between them left out.
const GAP: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// In `nui-cef\`, with `/`.
    path: String,
    size: u64,
    sha256: String,
    /// Its bytes in the zip.
    at: u64,
    packed: u64,
    deflated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub version: String,
    asset: String,
    /// The zip's SHA-256: what this download is called on the disk.
    sha256: String,
    files: Vec<Item>,
}

fn is_sha256(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

fn plain(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('.') && !s.ends_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
}

/// `file=<sha256> <size> <at> <packed> <deflate|store> <path>`
fn item(line: &str) -> Option<Item> {
    let mut w = line.trim().splitn(6, ' ');
    let sha256 = w.next().filter(|h| is_sha256(h))?.to_ascii_lowercase();
    let (size, at, packed) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?.parse().ok()?);
    let deflated = match w.next()? {
        "deflate" => true,
        "store" => false,
        _ => return None,
    };
    let path = w.next().filter(|p| p.split('/').all(plain))?.to_string();
    u64::checked_add(at, packed)?;
    Some(Item { path, size, sha256, at, packed, deflated })
}

fn parse(text: &str) -> Option<Wanted> {
    let all = |key: &'static str| text.lines().filter_map(move |l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()));
    let get = |key| all(key).next().map(str::to_string);
    let files = all("file").map(item).collect::<Option<Vec<_>>>().filter(|f| !f.is_empty())?;
    Some(Wanted {
        version: get("version").filter(|v| plain(v))?,
        asset: get("asset").filter(|a| plain(a) && a.ends_with(".zip"))?,
        sha256: get("sha256").filter(|h| is_sha256(h))?.to_ascii_lowercase(),
        files,
    })
}

/// The Chromium the VI:MP in `dir` shows pages with. None: a build by hand, which came without one.
fn wanted(dir: &Path) -> Result<Option<Wanted>, String> {
    let path = dir.join(FOLDER).join(WANTED);
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).map(Some).ok_or_else(|| format!("{} is damaged: install VI:MP again", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// When a file was last written, as INSTALLED keeps it.
fn written(m: &std::fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

/// The files of `w` that `dir` lacks or has otherwise than they should be. With none, INSTALLED says so.
fn missing(dir: &Path, w: &Wanted) -> Result<Vec<Item>, String> {
    let dir = dir.join(FOLDER);
    let stamp = dir.join(INSTALLED);
    let had = std::fs::read_to_string(&stamp).unwrap_or_default();
    let checked: HashSet<&str> = had.lines().skip(1).collect();
    let mut now = format!("{}\n", w.version);
    let mut out = Vec::new();
    for f in &w.files {
        let path = dir.join(&f.path);
        let Some(m) = std::fs::metadata(&path).ok().filter(|m| m.is_file() && m.len() == f.size) else {
            out.push(f.clone());
            continue;
        };
        let line = format!("{} {} {}", f.sha256, written(&m), f.path);
        // One that cannot be read is no reason to put another in its place: the game may have it.
        if !checked.contains(line.as_str()) && update::sha256_file(&path)? != f.sha256 {
            out.push(f.clone());
            continue;
        }
        now.push_str(&line);
        now.push('\n');
    }
    if out.is_empty() && had != now {
        std::fs::write(&stamp, now).map_err(|e| format!("cannot write {}: {e}", stamp.display()))?;
    }
    Ok(out)
}

/// Whether every file is in place, without downloading any.
pub fn ready(dir: &Path) -> Result<bool, String> {
    match wanted(dir)? {
        Some(w) => Ok(missing(dir, &w)?.is_empty()),
        None => Ok(true),
    }
}

/// This version's own release carries it. In a test (docs/UPDATES.md) VIMP_CHROMIUM_URL says where.
fn address(w: &Wanted) -> Result<String, String> {
    let test = std::env::var("VIMP_CHROMIUM_URL").ok().filter(|_| update::test_mode());
    let url = test.unwrap_or_else(|| format!("https://github.com/{REPO}/releases/download/v{}/{}", update::current(), w.asset.replace('+', "%2B")));
    if !update::test_mode() && !update::on_github(&url) {
        return Err(format!("{} is not on {REPO}'s releases ({url})", w.asset));
    }
    Ok(url)
}

/// The download while it comes: `<sha256>.part` has a file's bytes of the zip, `files\nui-cef\` the finished ones.
struct Work {
    dir: PathBuf,
}

impl Work {
    fn part(&self, f: &Item) -> PathBuf {
        self.dir.join(format!("{}.part", f.sha256))
    }

    fn files(&self) -> PathBuf {
        self.dir.join("files")
    }

    fn finished(&self, f: &Item) -> PathBuf {
        self.files().join(FOLDER).join(&f.path)
    }

    fn is_finished(&self, f: &Item) -> bool {
        std::fs::metadata(self.finished(f)).is_ok_and(|m| m.len() == f.size)
    }

    /// How many of its bytes of the zip are here.
    fn have(&self, f: &Item) -> u64 {
        if self.is_finished(f) {
            return f.packed;
        }
        std::fs::metadata(self.part(f)).map_or(0, |m| m.len()).min(f.packed)
    }

    fn have_all(&self, files: &[Item]) -> u64 {
        files.iter().map(|f| self.have(f)).sum()
    }

    /// Its bytes are all here: unpacks and checks it. False: they are not what they should be, and are gone.
    fn finish(&self, f: &Item) -> Result<bool, String> {
        let (part, to) = (self.part(f), self.finished(f));
        let fresh = self.dir.join(format!("{}.new", f.sha256));
        std::fs::create_dir_all(to.parent().unwrap_or(&self.dir)).map_err(|e| format!("cannot make the folder of {}: {e}", to.display()))?;
        let from = File::open(&part).map_err(|e| format!("cannot read {}: {e}", part.display()))?;
        let mut from: Box<dyn Read> = if f.deflated { Box::new(flate2::read::DeflateDecoder::new(from)) } else { Box::new(from) };
        let mut out = File::create(&fresh).map_err(|e| format!("cannot write {}: {e}", fresh.display()))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut left = f.size;
        let whole = loop {
            let Ok(n) = from.read(&mut buf) else { break false };
            if n == 0 {
                break left == 0;
            }
            if n as u64 > left {
                break false;
            }
            left -= n as u64;
            out.write_all(&buf[..n]).map_err(|e| format!("cannot write {}: {e}", fresh.display()))?;
        };
        drop((from, out));
        let good = whole && update::sha256_file(&fresh)? == f.sha256;
        if good {
            std::fs::rename(&fresh, &to).map_err(|e| format!("cannot write {}: {e}", to.display()))?;
        } else {
            let _ = std::fs::remove_file(&fresh);
        }
        let _ = std::fs::remove_file(&part);
        Ok(good)
    }
}

/// The files to ask for together: from where the first one stopped to the end of the last one. `have`: each one's
/// bytes that are here.
fn runs<'a>(files: &'a [Item], have: impl Fn(&Item) -> u64) -> Vec<Vec<(&'a Item, u64)>> {
    let mut left: Vec<(&Item, u64)> = files.iter().map(|f| (f, f.at + have(f))).filter(|(f, from)| *from < f.at + f.packed).collect();
    left.sort_by_key(|(f, _)| f.at);
    let mut out: Vec<Vec<(&Item, u64)>> = Vec::new();
    for next in left {
        match out.last_mut() {
            Some(run) if run.last().is_some_and(|(f, _)| (f.at + f.packed..=f.at + f.packed + GAP).contains(&next.1)) => run.push(next),
            _ => out.push(vec![next]),
        }
    }
    out
}

enum Stop {
    /// The connection: it is tried again, from where it stopped.
    Net(String),
    Final(String),
}

/// One request (`curl` makes it) for the files of `run`; `came(n)` for every n bytes of theirs says whether to go on.
fn fetch(curl: &dyn Fn() -> Command, work: &Work, run: &[(&Item, u64)], bad: &mut HashSet<String>, came: &mut impl FnMut(u64) -> bool) -> Result<(), Stop> {
    let (mut pos, end) = (run[0].1, run.last().map_or(0, |(f, _)| f.at + f.packed));
    // Through our hands instead of -o: when VI:MP closes, curl loses its pipe and stops too.
    let mut child = curl()
        .args(["--speed-limit", "1024", "--speed-time", "60", "-r", &format!("{pos}-{}", end - 1)])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Stop::Final(format!("cannot run curl.exe: {e}")))?;
    let mut read = || -> Result<(), Stop> {
        let mut out = child.stdout.take().ok_or_else(|| Stop::Final("curl.exe has no output".into()))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut files = run.iter();
        let mut open: Option<(&Item, u64, File)> = None;
        loop {
            let n = out.read(&mut buf).map_err(|e| Stop::Net(format!("cannot read from curl.exe: {e}")))?;
            if n == 0 {
                return Ok(());
            }
            let mut data = &buf[..n];
            while !data.is_empty() {
                let (f, from, mut file) = match open.take() {
                    Some(o) => o,
                    None => {
                        let (f, from) = files.next().ok_or_else(|| Stop::Final("the server sends more than it was asked for".into()))?;
                        let path = work.part(f);
                        let file = File::options().create(true).append(true).open(&path);
                        (*f, *from, file.map_err(|e| Stop::Final(format!("cannot write {}: {e}", path.display())))?)
                    }
                };
                if pos < from {
                    let skip = data.len().min((from - pos) as usize);
                    (data, pos) = (&data[skip..], pos + skip as u64);
                    open = Some((f, from, file));
                    continue;
                }
                let end = f.at + f.packed;
                let take = data.len().min((end - pos) as usize);
                file.write_all(&data[..take]).map_err(|e| Stop::Final(format!("cannot write {}: {e}", work.part(f).display())))?;
                (data, pos) = (&data[take..], pos + take as u64);
                if !came(take as u64) {
                    return Err(Stop::Final("stopped".into()));
                }
                if pos < end {
                    open = Some((f, from, file));
                    continue;
                }
                drop(file);
                if !work.finish(f).map_err(Stop::Final)? {
                    let why = format!("{} came otherwise than VI:MP's list says", f.path);
                    return Err(if bad.insert(f.sha256.clone()) { Stop::Net(why) } else { Stop::Final(why) });
                }
            }
        }
    };
    if let Err(e) = read() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    let status = child.wait_with_output().map_err(|e| Stop::Final(e.to_string()))?;
    if status.status.success() && pos >= end {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&status.stderr).trim().to_string();
    Err(Stop::Net(if said.is_empty() { "the connection ended early".into() } else { said }))
}

/// Downloads and checks `files` into `work`. `curl`: the program, asked for the zip.
fn download(curl: &dyn Fn() -> Command, work: &Work, files: &[Item], progress: &mut impl FnMut(u64, u64) -> bool) -> Result<(), String> {
    let total = files.iter().map(|f| f.packed).sum();
    let (mut bad, mut empty) = (HashSet::new(), 0);
    // Whole ones an earlier start had no time to unpack, and empty files, which nothing is asked for.
    for f in files {
        if !work.is_finished(f) && work.have(f) == f.packed {
            if f.packed == 0 {
                File::create(work.part(f)).map_err(|e| format!("cannot write {}: {e}", work.part(f).display()))?;
            }
            work.finish(f)?;
        }
    }
    loop {
        let todo = runs(files, |f| work.have(f));
        let Some(run) = todo.first() else { return Ok(()) };
        let start = work.have_all(files);
        let (mut done, mut last) = (start, Instant::now());
        if !progress(done, total) {
            return Err("stopped".into());
        }
        let r = fetch(curl, work, run, &mut bad, &mut |n| {
            done += n;
            if last.elapsed() < Duration::from_millis(250) {
                return true;
            }
            last = Instant::now();
            progress(done, total)
        });
        match r {
            Ok(()) => empty = 0,
            Err(Stop::Final(e)) => return Err(e),
            Err(Stop::Net(e)) => {
                empty = if done > start { 1 } else { empty + 1 };
                if empty >= TRIES {
                    return Err(format!("the download stopped: {e}"));
                }
                std::thread::sleep(Duration::from_secs(2 * u64::from(empty)));
            }
        }
    }
}

/// Every file of Chromium in place, downloading the ones that are not: nobody plays without them. `progress(done,
/// total)` in bytes to download says whether to go on. When another VI:MP is at it, waits for it. True: some came.
pub fn ensure(dir: &Path, mut progress: impl FnMut(u64, u64) -> bool) -> Result<bool, String> {
    ensure_in(&std::env::temp_dir().join("vimp-chromium"), dir, &mut progress)
}

fn ensure_in(base: &Path, dir: &Path, progress: &mut impl FnMut(u64, u64) -> bool) -> Result<bool, String> {
    let Some(w) = wanted(dir)? else { return Ok(false) };
    let mut files = missing(dir, &w)?;
    if files.is_empty() {
        return Ok(false);
    }
    let url = address(&w)?;
    let work = Work { dir: base.join(&w.sha256) };
    std::fs::create_dir_all(work.files()).map_err(|e| format!("cannot make {}: {e}", work.dir.display()))?;
    let path = base.join("lock");
    let lock = File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    while let Err(e) = lock.try_lock() {
        if let std::fs::TryLockError::Error(e) = e {
            return Err(format!("cannot lock {}: {e}", path.display()));
        }
        if !progress(work.have_all(&files), files.iter().map(|f| f.packed).sum()) {
            return Err("stopped".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // The other one may have been faster, or VI:MP another version by now.
    if wanted(dir)?.as_ref() != Some(&w) {
        return Err("another version of VI:MP was installed meanwhile".into());
    }
    files = missing(dir, &w)?;
    if !files.is_empty() {
        download(&|| update::curl_once(&url), &work, &files, progress)?;
        if wanted(dir)?.as_ref() != Some(&w) {
            return Err("another version of VI:MP was installed meanwhile".into());
        }
        // While they are put in place the client must not take them for whole.
        let stamp = dir.join(FOLDER).join(INSTALLED);
        match std::fs::remove_file(&stamp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("cannot replace {}: {e}", stamp.display())),
            _ => {}
        }
        update::install_files(&work.files(), dir)?;
        if let Some(f) = missing(dir, &w)?.first() {
            let _ = std::fs::remove_dir_all(&work.dir); // or the same copy would be put there again
            return Err(format!("{} was changed or taken away as soon as it was written: does an antivirus hold it?", dir.join(FOLDER).join(&f.path).display()));
        }
    }
    // This download and what others left; not the lock, which is held.
    for old in std::fs::read_dir(base).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
        let _ = std::fs::remove_dir_all(old.path());
    }
    Ok(true)
}

/// Wine (Proton, CrossOver) instead of Windows.
pub fn wine() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::core::{s, w};
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|nt| GetProcAddress(nt, s!("wine_get_version")).is_some())
    }
    #[cfg(not(windows))]
    false
}

/// "65 of 190 MB"
pub fn megabytes(done: u64, total: u64) -> String {
    format!("{:.0} of {:.0} MB", done as f64 / 1e6, total as f64 / 1e6)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "version=158.0.7\r\nasset=VI-MP-chromium-158.0.7-x64.zip\r\nsize=12\r\n";

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-chromium-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(FOLDER)).unwrap();
        d
    }

    fn sum(data: &[u8]) -> String {
        vimp_proto::sha256::hex(&vimp_proto::sha256::sha256(data))
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn item(path: &str, at: u64, packed: u64) -> Item {
        Item { path: path.into(), size: 1, sha256: sum(path.as_bytes()), at, packed, deflated: true }
    }

    #[test]
    fn reads_only_a_complete_safe_list() {
        let h = "AB".repeat(32);
        let full = format!("{HEAD}sha256={h}\r\nfile={h} 9 40 5 deflate locales/en-US.pak\r\nfile={h} 0 90 0 store a.txt\r\n");
        let w = parse(&full).unwrap();
        assert_eq!((w.version.as_str(), w.files.len(), w.sha256), ("158.0.7", 2, h.to_ascii_lowercase()));
        assert_eq!((w.files[0].path.as_str(), w.files[0].at, w.files[0].packed, w.files[0].deflated), ("locales/en-US.pak", 40, 5, true));
        assert!(parse(&format!("{HEAD}sha256={h}")).is_none(), "no files");
        for (a, b) in [
            ("VI-MP-ch", "../ch"),
            ("x64.zip", "x64.exe"),
            ("asset=VI", "asset=a/b"),
            ("locales/", "../"),
            ("locales/", "/"),
            ("locales/", "C:/"),
            ("locales/", "a\\"),
            (" deflate ", " lzma "),
            (" 40 ", " x "),
            (" 40 ", " 18446744073709551615 "),
        ] {
            assert!(parse(&full.replace(a, b)).is_none(), "{b}");
        }
    }

    #[test]
    fn missing_until_every_file_is_what_it_should_be() {
        let dir = tmp("missing");
        let cef = dir.join(FOLDER);
        assert_eq!(wanted(&dir), Ok(None), "a build by hand");
        assert_eq!(ready(&dir), Ok(true));
        std::fs::write(cef.join(WANTED), format!("{HEAD}sha256={}", "0".repeat(64))).unwrap();
        assert!(ready(&dir).is_err(), "a list without files");
        let line = |p: &str, d: &str| format!("file={} {} 0 1 store {p}\r\n", sum(d.as_bytes()), d.len());
        std::fs::write(cef.join(WANTED), format!("{HEAD}sha256={}\r\n{}{}", "0".repeat(64), line("a.dll", "one"), line("l/b.pak", "two"))).unwrap();
        let w = wanted(&dir).unwrap().unwrap();
        let lacks = || missing(&dir, &w).unwrap().into_iter().map(|f| f.path).collect::<Vec<_>>();
        std::fs::create_dir_all(cef.join("l")).unwrap();
        std::fs::write(cef.join("a.dll"), "one").unwrap();
        std::fs::write(cef.join("l/b.pak"), "tw").unwrap();
        assert_eq!(lacks(), ["l/b.pak"]);
        assert!(!cef.join(INSTALLED).exists(), "not whole");
        std::fs::write(cef.join("l/b.pak"), "twO").unwrap();
        assert_eq!(lacks(), ["l/b.pak"], "the same size is not enough");
        std::fs::write(cef.join("l/b.pak"), "two").unwrap();
        assert!(lacks().is_empty());
        assert!(std::fs::read_to_string(cef.join(INSTALLED)).unwrap().starts_with("158.0.7\n"));
        // Changed since it was checked.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(cef.join("a.dll"), "ONE").unwrap();
        assert_eq!(lacks(), ["a.dll"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn asks_together_for_what_is_together() {
        let far = 200 + GAP + 1;
        let files = [item("c", 200, 50), item("a", 10, 90), item("b", 130, 40), item("d", far + 50, 10)];
        let paths = |r: Vec<Vec<(&Item, u64)>>| r.iter().map(|r| r.iter().map(|(f, from)| (f.path.clone(), *from)).collect::<Vec<_>>()).collect::<Vec<_>>();
        let all = paths(runs(&files, |_| 0));
        assert_eq!(all, [vec![("a".into(), 10), ("b".into(), 130), ("c".into(), 200)], vec![("d".to_string(), far + 50)]]);
        // One that is here is not asked for, and one that was cut goes on from there.
        let left = paths(runs(&files, |f| match f.path.as_str() {
            "a" => 90,
            "b" => 15,
            "d" => 10,
            _ => 0,
        }));
        assert_eq!(left, [vec![("b".to_string(), 145), ("c".into(), 200)]]);
    }

    /// A download with curl from a file:// zip: cut, gone on with, with a file that does not come as listed.
    #[test]
    fn downloads_only_what_is_missing_and_goes_on() {
        let dir = tmp("download");
        // Not text, so that it stays long when packed.
        let noise = |seed: u32| {
            let mut x = seed;
            (0..700_000).map(|_| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 24) as u8 }).collect::<Vec<u8>>()
        };
        let data = [("a.dll", noise(1)), ("l/b.pak", noise(2)), ("empty", Vec::new()), ("c.dll", noise(3))];
        let mut zip = b"header".to_vec();
        let mut files = Vec::new();
        for (i, (path, d)) in data.iter().enumerate() {
            let packed = if i == 1 { d.clone() } else { deflate(d) };
            files.push(Item { path: path.to_string(), size: d.len() as u64, sha256: sum(d), at: zip.len() as u64, packed: packed.len() as u64, deflated: i != 1 });
            zip.extend(packed);
            zip.extend(b"the next header");
        }
        let path = dir.join("c.zip");
        std::fs::write(&path, &zip).unwrap();
        let url = format!("file:///{}", path.display().to_string().replace('\\', "/").trim_start_matches('/'));
        let work = Work { dir: dir.join("work") };
        std::fs::create_dir_all(work.files()).unwrap();
        let curl = move || {
            let mut c = update::tool("curl");
            c.args(["-fsS", "--proto", "=file", &url]);
            c
        };
        // The first two files, and a piece of the last one, as a cut left them.
        download(&curl, &work, &files[..2], &mut |_, _| true).unwrap();
        std::fs::write(work.part(&files[3]), &zip[files[3].at as usize..][..1000]).unwrap();
        let had = work.have_all(&files);
        let mut first = None;
        let total: u64 = files.iter().map(|f| f.packed).sum();
        download(&curl, &work, &files, &mut |done, all| {
            assert_eq!(all, total);
            first.get_or_insert(done);
            true
        })
        .unwrap();
        assert_eq!((first, had), (Some(had), files[0].packed + files[1].packed + 1000));
        for (f, (_, d)) in files.iter().zip(&data) {
            assert!(std::fs::read(work.finished(f)).unwrap() == *d, "{}", f.path);
            assert!(!work.part(f).exists());
        }
        // Stopped by the player: said as it is, and nothing of it is taken for a file.
        let mut wrong = files[3].clone();
        wrong.sha256 = "0".repeat(64);
        std::fs::remove_file(work.finished(&wrong)).unwrap();
        assert_eq!(download(&curl, &work, &[wrong.clone()], &mut |_, _| false).unwrap_err(), "stopped");
        assert!(download(&curl, &work, &[wrong.clone()], &mut |_, _| true).unwrap_err().contains("c.dll"));
        assert!(!work.finished(&wrong).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A whole install from a packed release folder, with no window: VIMP_UPDATE_URL set, VIMP_CHROMIUM_URL the
    /// file:// address of its Chromium zip and VIMP_TEST_INSTALL a copy of the folder to install into.
    #[test]
    #[ignore]
    fn chromium_live() {
        let dir = PathBuf::from(std::env::var_os("VIMP_TEST_INSTALL").unwrap());
        assert_eq!(ready(&dir), Ok(false), "Chromium is missing");
        assert_eq!(ensure(&dir, |_, _| false).unwrap_err(), "stopped");
        assert_eq!(ensure(&dir, |_, _| true), Ok(true));
        assert_eq!(ensure(&dir, |_, _| panic!("nothing to download")), Ok(false));
        // One file spoiled: that one alone comes again.
        let w = wanted(&dir).unwrap().unwrap();
        let f = w.files.iter().find(|f| f.path == "icudtl.dat").unwrap();
        std::fs::write(dir.join(FOLDER).join(&f.path), "x").unwrap();
        let mut size = 0;
        assert_eq!(ensure(&dir, |_, total| { size = total; true }), Ok(true));
        assert_eq!((size, ready(&dir)), (f.packed, Ok(true)));
    }
}
