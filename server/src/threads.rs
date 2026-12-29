//! The threads around the sync (docs/SERVER-THREADS.md): how many of each, the ones that send datagrams, the one that
//! reads them. What must never wait (the core) hands its work to these and goes on; when one of them cannot follow,
//! datagrams are lost and counted, as the network itself would lose them, and memory does not grow.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most threads `vimp_threads_send` and `vimp_threads_streamer` take.
pub const MAX_THREADS: usize = 32;
/// The threads there is always one of: sync, receive, voice, scripts, web, console log.
pub const FIXED: usize = 6;

/// How many threads the machine runs at once (1 when it does not say).
pub fn hardware() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The default of `vimp_threads_send` and `vimp_threads_streamer`: a quarter of the machine's threads, 1 to 4.
pub fn default_for(hardware: usize) -> usize {
    (hardware / 4).clamp(1, 4)
}

/// One datagram out.
pub type Datagram = (SocketAddr, Vec<u8>);

/// What went through the socket, for the stats line. `lost_*`: dropped because the thread that had to take them did not
/// follow.
#[derive(Default)]
pub struct Traffic {
    pub pkts_in: AtomicU64,
    pub lost_in: AtomicU64,
    pub pkts_out: AtomicU64,
    pub bytes_out: AtomicU64,
    pub lost_out: AtomicU64,
}

/// The most datagrams that wait for one sending thread.
const LANE_MAX: usize = 32_768;

enum Job {
    Send(Vec<Datagram>),
    /// Everything before it was sent.
    Flush(Sender<()>),
}

struct Lane {
    jobs: Sender<Job>,
    waiting: Arc<AtomicUsize>,
}

/// The sending threads. A player's datagrams always go through the same one, so they leave in order.
#[derive(Clone)]
pub struct Senders {
    lanes: Arc<[Lane]>,
    traffic: Arc<Traffic>,
}

impl Senders {
    pub fn start(sock: &Arc<UdpSocket>, threads: usize, traffic: &Arc<Traffic>) -> std::io::Result<Senders> {
        let lanes = (0..threads.max(1))
            .map(|i| {
                let (jobs, todo) = channel::<Job>();
                let waiting = Arc::new(AtomicUsize::new(0));
                let (sock, traffic, left) = (sock.clone(), traffic.clone(), waiting.clone());
                std::thread::Builder::new().name(format!("net-send-{i}")).spawn(move || {
                    for job in todo {
                        match job {
                            Job::Send(batch) => {
                                let n = batch.len();
                                let (mut sent, mut bytes) = (0, 0);
                                for (to, b) in batch {
                                    if sock.send_to(&b, to).is_ok() {
                                        sent += 1;
                                        bytes += b.len() as u64;
                                    }
                                }
                                left.fetch_sub(n, Relaxed);
                                traffic.pkts_out.fetch_add(sent, Relaxed);
                                traffic.bytes_out.fetch_add(bytes, Relaxed);
                            }
                            Job::Flush(done) => drop(done.send(())),
                        }
                    }
                })?;
                Ok(Lane { jobs, waiting })
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Senders { lanes: lanes.into(), traffic: traffic.clone() })
    }

    fn lane_of(&self, to: &SocketAddr) -> usize {
        let ip = match to.ip() {
            std::net::IpAddr::V4(a) => u32::from(a) as u64,
            std::net::IpAddr::V6(a) => (u128::from(a) ^ (u128::from(a) >> 64)) as u64,
        };
        // (The odd number spreads addresses that differ in a few bits, a port or the end of an IP, over the high ones.)
        let h = (ip ^ (u64::from(to.port()) << 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        (h % self.lanes.len() as u64) as usize
    }

    /// Never waits.
    pub fn send(&self, out: Vec<Datagram>) {
        if out.is_empty() {
            return;
        }
        if self.lanes.len() == 1 {
            return self.give(0, out);
        }
        let mut by_lane: Vec<Vec<Datagram>> = Vec::new();
        by_lane.resize_with(self.lanes.len(), Vec::new);
        for d in out {
            by_lane[self.lane_of(&d.0)].push(d);
        }
        for (i, batch) in by_lane.into_iter().enumerate().filter(|(_, b)| !b.is_empty()) {
            self.give(i, batch);
        }
    }

    fn give(&self, lane: usize, batch: Vec<Datagram>) {
        let (l, n) = (&self.lanes[lane], batch.len());
        if l.waiting.fetch_add(n, Relaxed) + n > LANE_MAX || l.jobs.send(Job::Send(batch)).is_err() {
            l.waiting.fetch_sub(n, Relaxed);
            self.traffic.lost_out.fetch_add(n as u64, Relaxed);
        }
    }

    /// Waits until what was given so far is sent, `most` at the most.
    pub fn flush(&self, most: Duration) {
        let end = Instant::now() + most;
        let (tx, done) = channel();
        let asked = self.lanes.iter().filter(|l| l.jobs.send(Job::Flush(tx.clone())).is_ok()).count();
        for _ in 0..asked {
            if done.recv_timeout(end.saturating_duration_since(Instant::now())).is_err() {
                return;
            }
        }
    }
}

/// Reads the socket for good, on the thread that calls it: `take` gets each datagram as it comes. It does nothing else,
/// so the system's receive buffer (64 KB on Windows) does not fill while the core works on a tick.
///
/// The socket blocks and has no timeout: on Windows a datagram that arrives as SO_RCVTIMEO ends can be lost (#342).
pub fn receive(sock: &UdpSocket, mut take: impl FnMut(SocketAddr, &[u8])) -> ! {
    let mut buf = [0u8; 1500];
    let mut failed = 0u32;
    loop {
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                failed = 0;
                take(from, &buf[..n]);
            }
            // On Windows, the ICMP "port unreachable" of an earlier send (WSAECONNRESET: the peer is gone, the timeout
            // drops it) and a datagram larger than any of ours (WSAEMSGSIZE). Many in a row: do not take a whole core.
            Err(_) => {
                failed = failed.saturating_add(1);
                if failed > 1000 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

/// Windows wakes a thread that waits for a time at its clock's next beat, 15.6 ms apart unless a program asks for less:
/// a wait of 3 ms took 14. Ticks and batches of poses left that late.
pub fn precise_waits() {
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(ms: u32) -> u32;
        }
        // SAFETY: it takes a number and touches no memory of ours. It holds for as long as the process lives: Windows
        // takes it back at its end.
        unsafe {
            timeBeginPeriod(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_players_datagrams_leave_in_order_whatever_the_threads() {
        let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let traffic = Arc::new(Traffic::default());
        let senders = Senders::start(&sock, 4, &traffic).unwrap();
        let peers: Vec<UdpSocket> = (0..8).map(|_| UdpSocket::bind("127.0.0.1:0").unwrap()).collect();
        for i in 0..50u8 {
            // A batch with some for everyone, as a tick's.
            senders.send(peers.iter().map(|p| (p.local_addr().unwrap(), vec![i])).collect());
        }
        senders.flush(Duration::from_secs(5));
        assert_eq!((traffic.pkts_out.load(Relaxed), traffic.bytes_out.load(Relaxed), traffic.lost_out.load(Relaxed)), (400, 400, 0));
        for p in &peers {
            p.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut b = [0u8; 8];
            let got: Vec<u8> = (0..50).map(|_| p.recv(&mut b).map(|_| b[0]).unwrap()).collect();
            assert_eq!(got, (0..50).collect::<Vec<u8>>());
        }
    }

    #[test]
    fn the_players_are_spread_over_the_threads() {
        let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let senders = Senders::start(&sock, 4, &Arc::default()).unwrap();
        for (what, addr) in [
            ("ports", (|i| SocketAddr::from(([10, 0, 0, 1], 50_000 + i))) as fn(u16) -> SocketAddr),
            ("addresses", |i| SocketAddr::from(([10, 0, (i >> 8) as u8, i as u8], 6672))),
        ] {
            let mut n = [0; 4];
            (0..400).for_each(|i| n[senders.lane_of(&addr(i))] += 1);
            assert!(n.iter().all(|&n| (60..=140).contains(&n)), "{what}: {n:?}");
        }
    }

    #[test]
    fn defaults_leave_room_for_the_other_threads() {
        assert_eq!([1, 2, 4, 8, 12, 16, 64].map(default_for), [1, 1, 1, 2, 3, 4, 4]);
    }
}
