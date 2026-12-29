//! The real server binary with a resource that does not come back for seconds: the players' poses, their voice and the
//! server's web pages go on meanwhile, because each has a thread of its own (docs/SERVER-THREADS.md).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vimp_proto::client::Client;
use vimp_proto::{Msg, Pose};

/// How long the resource holds its thread.
const HOG_MS: u64 = 3000;
/// The longest silence allowed meanwhile. Far under HOG_MS, far over what a busy test machine adds.
const QUIET_MS: u128 = 1000;

struct Server {
    process: Child,
    root: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

type Lines = Arc<Mutex<Vec<(Instant, String)>>>;

fn start(tag: &str, script: &str) -> (Server, SocketAddr, Lines) {
    let (udp, tcp) = loop {
        let udp = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        if let Ok(tcp) = TcpListener::bind(udp.local_addr().unwrap()) {
            break (udp, tcp);
        }
    };
    let addr = udp.local_addr().unwrap();
    let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("vimp-threads-{tag}-{}-{unique}", std::process::id()));
    let res = root.join("resources").join("hog");
    fs::create_dir_all(&res).unwrap();
    fs::write(res.join("fxmanifest.lua"), "fx_version 'cerulean'\nserver_script 'main.lua'").unwrap();
    fs::write(res.join("main.lua"), script).unwrap();
    fs::write(root.join("server.cfg"), "sv_master 0\nadd_ace builtin.everyone command.ban allow\nensure hog\n").unwrap();
    drop((udp, tcp));
    let mut process = Command::new(env!("CARGO_BIN_EXE_vimp-server"))
        .current_dir(&root)
        .args(["--bind", &addr.to_string(), "--cfg", "server.cfg"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let lines: Lines = Arc::default();
    let (out, to) = (process.stdout.take().unwrap(), lines.clone());
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            to.lock().unwrap().push((Instant::now(), l));
        }
    });
    (Server { process, root }, addr, lines)
}

fn said(lines: &Lines, what: &str) -> Option<Instant> {
    lines.lock().unwrap().iter().find(|(_, l)| l.contains(what)).map(|(at, _)| *at)
}

fn all(lines: &Lines) -> String {
    lines.lock().unwrap().iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n")
}

struct Peer {
    cl: Client,
    sock: UdpSocket,
    /// When a newer pose of the other player came, and when a frame of their voice did.
    poses: Vec<Instant>,
    voice: Vec<Instant>,
    newest: Option<u32>,
}

impl Peer {
    fn new(name: &str, server: SocketAddr) -> Peer {
        let sock = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sock.connect(server).unwrap();
        sock.set_nonblocking(true).unwrap();
        Peer { cl: Client::new(name), sock, poses: Vec::new(), voice: Vec::new(), newest: None }
    }

    fn turn(&mut self, now: u64, other: Option<u16>) {
        let mut buf = [0u8; 2048];
        while let Ok(n) = self.sock.recv(&mut buf) {
            if let Some(Msg::VoiceFrom { .. }) = Msg::decode(&buf[..n]) {
                self.voice.push(Instant::now());
            }
            self.cl.on_datagram(&buf[..n], now);
        }
        let t = other.and_then(|o| self.cl.remotes.get(&o)).and_then(|r| r.timeline.last_t());
        if t.is_some() && t != self.newest {
            self.newest = t;
            self.poses.push(Instant::now());
        }
        for d in self.cl.tick(now) {
            let _ = self.sock.send(&d);
        }
    }
}

/// The longest time in `from..to` with none of `at`.
fn longest_gap(at: &[Instant], from: Instant, to: Instant) -> u128 {
    let mut last = from;
    let mut most = 0;
    for &t in at.iter().filter(|t| **t > from && **t < to) {
        most = most.max((t - last).as_millis());
        last = t;
    }
    most.max((to - last).as_millis())
}

fn info_json(addr: SocketAddr) -> std::io::Result<String> {
    let mut c = TcpStream::connect_timeout(&addr, Duration::from_millis(500))?;
    c.set_read_timeout(Some(Duration::from_millis(1000)))?;
    write!(c, "GET /info.json HTTP/1.1\r\nHost: {addr}\r\n\r\n")?;
    let mut s = String::new();
    c.read_to_string(&mut s)?;
    Ok(s)
}

#[test]
fn a_script_that_hangs_stops_neither_poses_nor_voice_nor_http() {
    // It waits for both players, says so, and then does not give its thread back for HOG_MS.
    let script = format!(
        "CreateThread(function()
            while #GetPlayers() < 2 do Wait(50) end
            Wait(1000)
            print('hog begins')
            Wait(100)
            local t = GetGameTimer()
            while GetGameTimer() - t < {HOG_MS} do end
            print('hog ends')
        end)"
    );
    let (_server, addr, lines) = start("hang", &script);
    let begun = Instant::now();
    let mut peers = [Peer::new("Ana", addr), Peer::new("Bea", addr)];
    let (mut next_move, mut next_voice, mut seq) = (0u64, 0u64, 0u16);
    let mut info: Option<std::thread::JoinHandle<std::io::Result<String>>> = None;
    let (from, to) = loop {
        assert!(begun.elapsed() < Duration::from_secs(40), "the resource never ended:\n{}", all(&lines));
        let now = begun.elapsed().as_millis() as u64 + 1;
        let ids = [peers[0].cl.id, peers[1].cl.id];
        for (i, p) in peers.iter_mut().enumerate() {
            p.turn(now, ids[1 - i]);
        }
        if let [Some(a), Some(b)] = ids {
            if now >= next_move {
                next_move = now + 33;
                for (p, id, y) in [(0, a, 0.0), (1, b, 3.0)] {
                    let pos = [(now % 4000) as f32 / 1000.0, y, 0.0];
                    peers[p].cl.send_move(id, Pose { pos, ..Pose::default() }, now);
                }
            }
            if now >= next_voice {
                next_voice = now + 20;
                seq = seq.wrapping_add(1);
                let m = Msg::Voice { seq, flags: 0, range: 15.0, channels: vec![], players: vec![b], data: vec![0xFC; 40] };
                let _ = peers[0].sock.send(&m.encode());
            }
        }
        if let Some(from) = said(&lines, "hog begins") {
            // In the middle of it.
            if info.is_none() && from.elapsed() > Duration::from_millis(HOG_MS / 2) {
                info = Some(std::thread::spawn(move || info_json(addr)));
            }
            if let Some(to) = said(&lines, "hog ends") {
                break (from, to);
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    assert!((to - from).as_millis() as u64 >= HOG_MS, "it did not hold its thread:\n{}", all(&lines));
    let poses = longest_gap(&peers[1].poses, from, to);
    let voice = longest_gap(&peers[1].voice, from, to);
    let page = info.expect("asked during the hang").join().unwrap();
    println!("while the resource held its thread {} ms: poses at most {poses} ms apart, voice {voice} ms", (to - from).as_millis());
    assert!(poses < QUIET_MS, "no pose for {poses} ms");
    assert!(voice < QUIET_MS, "no voice for {voice} ms");
    assert!(page.as_ref().is_ok_and(|p| p.starts_with("HTTP/1.1 200") && p.contains("hog")), "{page:?}");
    // Who runs the server is told which resource it is.
    assert!(all(&lines).contains("scripts: \"hog\" has held the scripts"), "{}", all(&lines));
}

/// What scripts read and ask for while the sync goes on without them.
#[test]
fn scripts_and_sync_agree_though_neither_waits_for_the_other() {
    let script = r#"
        local function hold(ms) local t = GetGameTimer() while GetGameTimer() - t < ms do end end
        local heard = 0
        RegisterConsoleListener(function(channel, message)
            if message:find('no player 999') then heard = heard + 1 end
            if message:find('no player 999') or message:find('listen now') then SetPlayerRoutingBucket(999, 1) end
        end)
        AddEventHandler('playerJoining', function() SetPlayerRoutingBucket(source, 7) end)
        AddEventHandler('playerDropped', function()
            print(('dropped %s bucket %d'):format(GetPlayerName(source), GetPlayerRoutingBucket(source)))
        end)
        CreateThread(function()
            while #GetPlayers() < 3 do Wait(20) end
            print('listen now')
            while #GetAllVehicles() == 0 do Wait(0) end
            local car = GetAllVehicles()[1]
            Wait(300)
            DeleteEntity(car)
            hold(300)
            local back = 0
            for i = 1, 20 do Wait(0) if DoesEntityExist(car) then back = back + 1 end end
            print('car back ' .. back)
            print('hold begins')
            Wait(100)
            hold(1500)
            print('hold ends')
            Wait(1000)
            print('listener heard ' .. heard)
        end)
    "#;
    let (server, addr, lines) = start("agree", script);
    let begun = Instant::now();
    let mut peers = [Peer::new("Ana", addr), Peer::new("Bea", addr), Peer::new("Cid", addr)];
    let mut banned = false;
    let mut car = false;
    // Ana bans Bea and leaves while a script holds the others; Cid's game just stops.
    while said(&lines, "dropped Cid").is_none() || said(&lines, "listener heard").is_none() {
        assert!(begun.elapsed() < Duration::from_secs(45), "{}", all(&lines));
        let now = begun.elapsed().as_millis() as u64 + 1;
        let n = if said(&lines, "hold begins").is_some() { 2 } else { 3 };
        for p in peers.iter_mut().take(n).skip(usize::from(banned)) {
            p.turn(now, None);
        }
        if !car && peers[0].cl.id.is_some() {
            car = true;
            peers[0].cl.claim(1, vimp_proto::ENTITY_VEHICLE);
        }
        if !banned && said(&lines, "hold begins").is_some_and(|at| at.elapsed() > Duration::from_millis(400)) {
            let bea = peers[1].cl.id.unwrap();
            peers[0].cl.send_blob(vimp_proto::blob::KIND_CHAT, format!("/ban {bea}").as_bytes());
            for k in 0..20 {
                peers[0].turn(now + k * 10, None);
                std::thread::sleep(Duration::from_millis(10));
            }
            let bye = peers[0].cl.bye();
            let _ = peers[0].sock.send(&bye);
            banned = true;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let text = all(&lines);
    assert!(text.contains("dropped Cid bucket 7"), "a handler reads who timed out:\n{text}");
    assert!(text.contains("car back 0"), "a deleted entity stays deleted:\n{text}");
    assert!(text.contains("listener heard 0"), "a listener is not given what it caused:\n{text}");
    assert_eq!(text.matches("no player 999").count(), 1, "{text}");
    assert!(text.contains("dropped Bea"), "the ban holds though who gave it left:\n{text}");
    let bans = fs::read_to_string(server.root.join("bans.json")).unwrap();
    assert!(bans.contains("vimp:Bea"), "{bans}");
}

/// `Wait(0)` comes back 20 times a second as it always did, whatever the tick: a faster sync does not make every
/// resource's loops cost more.
#[test]
fn a_faster_tick_does_not_run_the_scripts_more_often() {
    let script = "CreateThread(function() Wait(1000) local n, from = 0, GetGameTimer() \
        while GetGameTimer() - from < 2000 do n = n + 1 Wait(0) end print('turns ' .. n) end)";
    let (_server, _, lines) = start("wait", script);
    let begun = Instant::now();
    while said(&lines, "turns ").is_none() && begun.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let said = all(&lines);
    let turns: u32 = said.split("turns ").nth(1).and_then(|s| s.split_whitespace().next()?.parse().ok()).expect(&said);
    // 40 in 2 s; fewer when the test machine is busy.
    assert!((10..=48).contains(&turns), "{turns} in 2 s, at a tick of 60 Hz");
}

#[test]
fn quit_ends_a_server_whose_script_never_comes_back() {
    let (mut server, _addr, lines) = start("stuck", "CreateThread(function() Wait(200) while true do end end)");
    let begun = Instant::now();
    while said(&lines, "has held the scripts").is_none() {
        assert!(begun.elapsed() < Duration::from_secs(20), "{}", all(&lines));
        std::thread::sleep(Duration::from_millis(20));
    }
    server.process.stdin.as_mut().unwrap().write_all(b"quit\n").unwrap();
    while server.process.try_wait().unwrap().is_none() {
        assert!(begun.elapsed() < Duration::from_secs(40), "still running:\n{}", all(&lines));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(all(&lines).contains("quit: the resources do not stop"), "{}", all(&lines));
}

#[test]
fn quit_stops_the_resources_and_ends_the_process() {
    let (mut server, _addr, lines) = start("quit", "AddEventHandler('onResourceStop', function(r) print('stopping ' .. r) end)\nprint('up')");
    let begun = Instant::now();
    while said(&lines, "up").is_none() {
        assert!(begun.elapsed() < Duration::from_secs(20), "{}", all(&lines));
        std::thread::sleep(Duration::from_millis(20));
    }
    server.process.stdin.as_mut().unwrap().write_all(b"quit\n").unwrap();
    let code = loop {
        if let Some(c) = server.process.try_wait().unwrap() {
            break c;
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "still running:\n{}", all(&lines));
        std::thread::sleep(Duration::from_millis(20));
    };
    std::thread::sleep(Duration::from_millis(200));
    assert!(code.success(), "{code:?}");
    // The last lines are written before the process ends.
    let text = all(&lines);
    assert!(text.contains("stopping hog") && text.contains("quit: the server stopped"), "{text}");
}
