//! What the server does not send: a pose a player has, and one datagram for each of the states that change all the time.
//! None of it may cost anything: a lost pose is made up for, and what is urgent does not wait.

use super::*;
use vimp_proto::{blob, Item};

/// The times at which `core` sends Beto a pose of Ana, who says one and then no more, over `ms`.
fn repeats(x_beto: f32, ms: u64) -> Vec<u64> {
    let mut core = Core::new(Config::default());
    for (peer, name) in [(1, "Ana"), (2, "Beto")] {
        core.on_datagram(addr(peer), &Msg::Hello { version: vimp_proto::VERSION, name: name.into() }.encode(), 0);
    }
    let ids = core.player_ids();
    for (peer, x) in [(2, x_beto), (1, 0.0)] {
        core.on_datagram(addr(peer), &Msg::Move { net: ids[peer - 1], seq: 1, t: 1, pose: at(x) }.encode(), 1);
    }
    let mut times = Vec::new();
    for now in (50..=ms).step_by(50) {
        core.poll(now);
        core.step(now);
        let told = core.take_out().into_iter().filter(|(to, _)| *to == addr(2)).any(|(_, b)| {
            matches!(Msg::decode(&b), Some(Msg::Snapshot { moved, .. }) if moved.iter().any(|m| m.net == ids[0]))
        });
        if told {
            times.push(now);
        }
    }
    times
}

#[test]
fn a_pose_a_player_has_is_said_again_less_and_less_but_never_stops() {
    for x in [10.0, 200.0] {
        let times = repeats(x, 10_000);
        assert!(times.len() <= 14, "{} m: sent {} times in 10 s: {times:?}", x, times.len());
        // Should the first one have been lost.
        let again = times[1] - times[0];
        assert!(again <= if x < 50.0 { 50 } else { 100 }, "{x} m: again after {again} ms only");
        // A game takes an entity without news for 5 s for gone: several of these may be lost in a row.
        assert!(times.windows(2).all(|t| t[1] - t[0] <= 1000), "{x} m: silent too long: {times:?}");
        assert!(*times.last().unwrap() >= 9_000, "{x} m: it stopped: {times:?}");
    }
}

/// Six drivers whose steering changes every few ms, and one of them fires: each player is sent the steering at most once
/// in `relay_batch_ms`, ends up with the last of it, and has the shot as soon as if nothing had been held back.
#[test]
fn steering_goes_together_and_a_shot_does_not_wait_for_it() {
    let mut w = World::new(Conditions::PERFECT, 7);
    w.step_ms = 1;
    let all: Vec<usize> = (0..6).map(|i| w.add(&format!("P{i}"))).collect();
    for &i in &all {
        w.cl[i].hello_net(blob::NET_BATCH);
    }
    w.run(1500, |w| (0..6).for_each(|i| w.walk(i, at(i as f32))));
    let steer = |w: &mut World| {
        let i = (w.now % 6) as usize;
        let id = w.id(i);
        w.cl[i].set_node(id, vimp_proto::NODE_CONTROLS, vimp_proto::controls((w.now % 200) as f32 / 200.0, 0.5, 0.0, 0.0));
    };
    let (mut batches, mut shots) = (0, Vec::new());
    let end = w.now + 1000;
    while w.now < end {
        steer(&mut w);
        let (now, id) = (w.now, w.id(0));
        if now % 97 == 0 {
            let l = w.local(0);
            w.cl[0].event(id, EVENT_SHOOT, vec![1; 12], l);
            shots.push(now);
        }
        let mut gone_on = false;
        w.frame_observed(|to, b| {
            if to != addr(2) {
                return;
            }
            if let Some(Msg::RelBatch { items, .. }) = Msg::decode(b) {
                batches += 1;
                gone_on |= items.iter().any(|(_, i)| matches!(i, Item::Event { event: EVENT_SHOOT, .. }));
            }
        });
        if gone_on {
            let sent = shots.remove(0);
            assert!(now - sent <= 2, "a shot waited {} ms at the server", now - sent);
        }
    }
    assert!(shots.len() <= 1, "shots that never went on: {shots:?}");
    // At most 100 a second for the steering, one for each shot and one a tick (~190 when each change went alone).
    assert!(batches <= 130, "{batches} datagrams of reliable items in a second");
    w.run(300, |_| {});
    for &i in &all[1..] {
        let id = w.id(i);
        let holds = |c: &Client| c.remotes[&id].nodes[&vimp_proto::NODE_CONTROLS].1.clone();
        assert_eq!(Some(holds(&w.cl[0])), w.core.entity_held(id).map(|h| h.nodes[&vimp_proto::NODE_CONTROLS].1.clone()));
    }
}

/// The last change of steering before a quiet moment waits for the end of the 10 ms, not for the next tick.
#[test]
fn what_is_held_back_goes_when_its_time_is_up() {
    let mut w = World::new(Conditions::PERFECT, 9);
    w.step_ms = 1;
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.cl[b].hello_net(blob::NET_BATCH);
    w.run(1500, |w| w.walk(a, at(0.0)));
    while w.now % 50 != 5 {
        w.frame();
    }
    let (start, id) = (w.now, w.id(a));
    let mut sent = Vec::new();
    for ms in 0..40 {
        if ms == 0 || ms == 3 {
            w.cl[a].set_node(id, vimp_proto::NODE_CONTROLS, vimp_proto::controls(0.1 + ms as f32 / 10.0, 0.5, 0.0, 0.0));
        }
        let now = w.now;
        w.frame_observed(|to, d| {
            let Some(Msg::RelBatch { items, .. }) = Msg::decode(d).filter(|_| to == addr(b + 1)) else { return };
            if items.iter().any(|(_, i)| matches!(i, Item::Node { node: vimp_proto::NODE_CONTROLS, .. })) {
                sent.push(now - start);
            }
        });
    }
    assert!(sent.len() == 2 && sent[0] <= 2 && (10..=13).contains(&sent[1]), "steering went on after {sent:?} ms");
}
