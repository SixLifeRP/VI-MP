//! How regularly poses come out of a running server: `pose_gaps -- 127.0.0.1:30120 64 20` has 64 players walk within
//! sight of each other for 20 s, each sending 30 poses a second, and tells how long the others wait between two poses
//! of the same player. What the players' games smooth over is what is left of 33 ms.

use std::collections::HashMap;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

use vimp_proto::client::Client;
use vimp_proto::{blob, Pose};

/// A player: its socket, the newest pose it has of each other one and when it came, and when it sends its next.
type Player = (Client, UdpSocket, HashMap<u16, (u32, Instant)>, u64);

fn main() {
    let mut a = std::env::args().skip(1);
    let addr = a.next().expect("the server's address");
    let players: usize = a.next().map_or(64, |v| v.parse().unwrap());
    let secs: u64 = a.next().map_or(20, |v| v.parse().unwrap());
    vimp_server::threads::precise_waits();
    let mut all: Vec<Player> = (0..players)
        .map(|i| {
            let s = UdpSocket::bind("127.0.0.1:0").unwrap();
            s.connect(&addr).unwrap();
            s.set_nonblocking(true).unwrap();
            (Client::new(&format!("p{i}")), s, HashMap::new(), i as u64 * 33 / players as u64)
        })
        .collect();
    let begun = Instant::now();
    // It counts from 3 s after everyone is in: the server lets four at a time join from one address, so that takes from
    // no time to some seconds.
    let mut from: Option<Instant> = None;
    // What a game asks for: compact poses, several messages in a datagram.
    let caps = blob::NET_PLAYER_BASELINE | blob::NET_BATCH | blob::NET_QUANT | blob::NET_PACKED | blob::NET_TOKEN;
    let mut asked = vec![false; players];
    let len = Duration::from_secs(secs);
    let mut gaps: Vec<f64> = Vec::new();
    let mut buf = [0u8; 2048];
    while from.map_or(begun.elapsed() < Duration::from_secs(60), |f| f.elapsed() < len) {
        if from.is_none() && all.iter().all(|p| p.0.id.is_some()) {
            from = Some(Instant::now() + Duration::from_secs(3));
        }
        let now = begun.elapsed().as_millis() as u64 + 1;
        for (i, (cl, sock, seen, next)) in all.iter_mut().enumerate() {
            while let Ok(n) = sock.recv(&mut buf) {
                cl.on_datagram(&buf[..n], now);
                let at = Instant::now();
                // One in eight watches: enough gaps, little work beside the server's.
                for (&id, r) in cl.remotes.iter().filter(|_| i % 8 == 0) {
                    let Some(t) = r.timeline.last_t() else { continue };
                    let e = seen.entry(id).or_insert((t, at));
                    if e.0 != t {
                        if from.is_some_and(|f| at > f) {
                            gaps.push((at - e.1).as_secs_f64() * 1000.0);
                        }
                        *e = (t, at);
                    }
                }
            }
            if cl.id.is_some() && !std::mem::replace(&mut asked[i], true) {
                cl.hello_net(caps);
            }
            if let Some(id) = cl.id.filter(|_| now >= *next) {
                // From when it is in, not all it would have sent before.
                *next = if *next + 1000 < now { now + *next % 33 } else { *next + 33 };
                let angle = now as f32 / 5000.0 + i as f32;
                cl.send_move(id, Pose { pos: [20.0 * angle.cos(), 20.0 * angle.sin(), 0.0], ..Pose::default() }, now);
            }
            for d in cl.tick(now) {
                let _ = sock.send(&d);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let joined = all.iter().filter(|p| p.0.id.is_some()).count();
    gaps.sort_by(f64::total_cmp);
    let p = |q: f64| gaps.get(((gaps.len().max(1) - 1) as f64 * q) as usize).copied().unwrap_or(f64::NAN);
    println!("{joined}/{players} players, {} gaps: p50 {:.0} ms, p95 {:.0}, p99 {:.0}, p99.9 {:.0}, max {:.0}", gaps.len(), p(0.5), p(0.95), p(0.99), p(0.999), p(1.0));
}
