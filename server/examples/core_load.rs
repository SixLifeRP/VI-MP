//! How long the server's sync work takes, phase by phase, with many players and no socket:
//! `cargo run --release -p vimp-server --example core_load -- [players] [seconds] [spread in metres] [streamer threads] [ticks a second]`.
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use vimp_proto::client::Client;
use vimp_proto::{blob, Msg, Pose};
use vimp_server::{Config, Core};

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 - 1.0) * p) as usize).copied().unwrap_or(0.0)
}

fn main() {
    let a: Vec<f64> = std::env::args().skip(1).filter_map(|s| s.parse().ok()).collect();
    let n = a.first().map_or(128, |v| *v as usize);
    let secs = a.get(1).map_or(10, |v| *v as u64);
    let spread = a.get(2).map_or(400.0, |v| *v as f32);
    let streamer = a.get(3).map_or(1, |v| *v as usize);
    let hz = a.get(4).map_or(vimp_proto::DEFAULT_TICK_HZ, |v| *v as u16);
    let talkers = n / 8;
    let addr = |i: usize| SocketAddr::from(([127, 0, 0, 1], 10_000 + i as u16));
    let mut core = Core::new(Config { max: n, threads_streamer: streamer, tick_hz: hz, ..Config::default() });
    let mut cl: Vec<Client> = (0..n).map(|i| Client::new(&format!("P{i}"))).collect();
    let (mut tick, mut copies) = (Vec::new(), Vec::new());
    let (mut dgram, mut voice) = (Duration::ZERO, Duration::ZERO);
    let (mut out_n, mut out_b, mut in_n, mut voice_out) = (0u64, 0u64, 0u64, 0u64);
    // What a game asks for: compact poses, several messages in a datagram.
    let caps = blob::NET_PLAYER_BASELINE | blob::NET_BATCH | blob::NET_QUANT | blob::NET_PACKED | blob::NET_TOKEN;
    let mut asked = vec![false; n];
    let warm = 4000;
    let mut to_server: Vec<(usize, Vec<u8>)> = Vec::new();
    for now in (0..warm + secs * 1000).step_by(5) {
        let on = now >= warm;
        for (i, c) in cl.iter_mut().enumerate() {
            to_server.extend(c.tick(now).into_iter().map(|d| (i, d)));
            if let Some(id) = c.id {
                if !std::mem::replace(&mut asked[i], true) {
                    c.hello_net(caps);
                }
                if (now / 5 + i as u64).is_multiple_of(7) {
                    let ang = i as f32 * 2.399 + now as f32 / 20_000.0;
                    let r = spread * (i as f32 / n as f32).sqrt();
                    c.send_move(id, Pose { pos: [ang.cos() * r, ang.sin() * r, 0.0], vel: [3.0, 1.0, 0.0], ..Pose::default() }, now);
                }
            }
        }
        let t = Instant::now();
        let k = to_server.len() as u64;
        for (i, d) in to_server.drain(..) {
            core.on_datagram(addr(i), &d, now);
        }
        core.poll(now);
        if on {
            dgram += t.elapsed();
            in_n += k;
        }
        let mut outs = core.take_out();
        if now % 20 == 0 {
            let t = Instant::now();
            for i in 0..talkers {
                let m = Msg::Voice { seq: (now / 20) as u16, flags: vimp_proto::VF_PROXIMITY, range: 40.0, channels: vec![], players: vec![], data: vec![1; 60] };
                core.on_datagram(addr(i * 8), &m.encode(), now);
            }
            let v = core.take_out();
            if on {
                voice += t.elapsed();
                voice_out += v.len() as u64;
            }
        }
        if now * u64::from(hz) / 1000 != (now + 5) * u64::from(hz) / 1000 {
            let t = Instant::now();
            core.step(now);
            if on {
                tick.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            // What the other threads get of it each tick (docs/SERVER-THREADS.md).
            let t = Instant::now();
            std::hint::black_box((core.voice_room(), core.entity_views(), core.player_names(), core.chat_commands()));
            if on {
                copies.push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        outs.extend(core.take_out());
        core.take_script_in();
        core.log.clear();
        if on {
            out_n += outs.len() as u64;
            out_b += outs.iter().map(|o| o.1.len() as u64).sum::<u64>();
        }
        for (to, d) in outs {
            cl[(to.port() - 10_000) as usize].on_datagram(&d, now);
        }
    }
    let s = secs as f64;
    let busy = (tick.iter().sum::<f64>() + dgram.as_secs_f64() * 1000.0) / s;
    println!(
        "{n} players over {spread} m, {streamer} streamer thread(s), {hz} Hz: tick avg {:.2} ms, p99 {:.2}, max {:.2}, copies for the other threads {:.3} | datagrams in {:.0}/s cost {:.1} ms/s | voice in {}/s out {:.0}/s cost {:.1} ms/s | out {:.0} dgram/s {:.1} MB/s | sync busy {busy:.0} ms/s",
        tick.iter().sum::<f64>() / tick.len() as f64, pct(&mut tick.clone(), 0.99), pct(&mut tick.clone(), 1.0), copies.iter().sum::<f64>() / copies.len() as f64,
        in_n as f64 / s, dgram.as_secs_f64() * 1000.0 / s, talkers * 50, voice_out as f64 / s, voice.as_secs_f64() * 1000.0 / s,
        out_n as f64 / s, out_b as f64 / s / 1e6,
    );
}
