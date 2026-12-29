//! What the sync promises, whatever happened before: once things settle, every game holds what the server holds of
//! everything around it, and the server holds what each owner last said. Players walk in and out of range, change routing
//! bucket, stop, take each other's cars, hand people over, leave and come back, all over a bad network; then every copy
//! is compared with the original. Not the way there (how far behind a copy is: `vimp-netbench`), only where it ends.
use super::{at, Conditions, Config, World};
use std::collections::{BTreeMap, BTreeSet};
use vimp_proto::sim::Rng;
use vimp_proto::{blob, Pose, ENTITY_PED, ENTITY_VEHICLE, NODE_VEHICLE};

/// Two streets out of each other's range.
const STREETS: [f32; 2] = [0.0, 1_000.0];
/// In range for sure, and out of it for sure: between the two it depends on where one came from.
const NEAR: f32 = 300.0;
const FAR: f32 = 350.0;
/// What a game of today asks for.
const CAPS: u8 = blob::NET_BATCH | blob::NET_QUANT | blob::NET_TOKEN | blob::NET_PLAYER_BASELINE | blob::NET_PACKED;

const OF_PLAYERS: [u8; 7] = [
    vimp_proto::NODE_APPEARANCE,
    vimp_proto::NODE_WEAPON,
    vimp_proto::NODE_HEALTH,
    vimp_proto::NODE_MOTION,
    vimp_proto::NODE_OUTFIT,
    vimp_proto::NODE_OUTFIT + 1,
    vimp_proto::NODE_GRIME,
];
const OF_CARS: [u8; 4] = [vimp_proto::NODE_VEHSTATE, vimp_proto::NODE_CONTROLS, vimp_proto::NODE_FUEL, vimp_proto::NODE_UNSEEN];
const OF_PEOPLE: [u8; 2] = [vimp_proto::NODE_HEALTH, vimp_proto::NODE_WEAPON];

/// (entity, node) -> what its owner said last.
type Said = BTreeMap<(u16, u8), Vec<u8>>;

struct Body {
    pose: Pose,
    street: usize,
    walks_until: u64,
    /// The session it said its hellos in: another one starts over.
    greeted: Option<u64>,
    wants: Option<u16>,
    drives: Option<u16>,
}

struct Town {
    w: World,
    rng: Rng,
    caps: u8,
    who: Vec<Body>,
    /// Where each car and person stands in its owner's game.
    things: BTreeMap<u16, Pose>,
    local: u16,
}

impl Town {
    fn new(cond: Conditions, caps: u8, seed: u64) -> Town {
        let cfg = Config { worldsync: true, npc_handover: true, ..Config::default() };
        Town { w: World::with(cfg, cond, seed), rng: Rng::new(seed * 7919 + 1), caps, who: Vec::new(), things: BTreeMap::new(), local: 0 }
    }

    fn join(&mut self) -> usize {
        let i = self.w.begin_join(&format!("P{}", self.who.len()));
        self.w.cl[i].set_rto(self.caps != 0, self.caps != 0);
        let street = self.pick(2);
        let pose = self.spot(street);
        self.who.push(Body { pose, street, walks_until: 0, greeted: None, wants: None, drives: None });
        i
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.rng.next_u64() % n as u64) as usize
    }

    fn spot(&mut self, street: usize) -> Pose {
        let (x, y) = (self.rng.f() as f32 * 80.0 - 40.0, self.rng.f() as f32 * 80.0 - 40.0);
        Pose { pos: [STREETS[street] + x, y, 20.0], heading: self.rng.f() as f32 * 6.0, ..Pose::default() }
    }

    fn alive(&self) -> Vec<usize> {
        (0..self.who.len()).filter(|&i| !self.w.dead[i] && self.w.cl[i].id.is_some()).collect()
    }

    /// The cars and people client `i` takes for its own.
    fn owned(&self, i: usize) -> Vec<u16> {
        let c = &self.w.cl[i];
        let ours = |net: &u16| c.owners.get(net).is_none_or(|o| Some(o.0) == c.id);
        let all: BTreeSet<u16> = c.mine.values().chain(c.driving.keys()).copied().filter(ours).collect();
        all.into_iter().collect()
    }

    fn kind(&self, net: u16) -> Option<u8> {
        self.w.core.entity_held(net).map(|h| h.kind)
    }

    /// New data for a node: some of the right size, never the same twice in a row.
    fn data(&mut self, node: u8) -> Vec<u8> {
        let r = self.rng.next_u64();
        let hp = 1 + (r % 199) as i16;
        match node {
            vimp_proto::NODE_APPEARANCE => vimp_proto::appearance(0xFBF1_DAE4_1545_B75D, r),
            vimp_proto::NODE_WEAPON => vimp_proto::weapon(r & 0xFFFF_FFFF, false),
            vimp_proto::NODE_HEALTH => vimp_proto::health(hp, false),
            vimp_proto::NODE_MOTION => vimp_proto::motion((r % 4) as u8, (r >> 8) as u8 & 1, 0, -1),
            vimp_proto::NODE_GRIME => vimp_proto::grime((r % 16) as u8, (r >> 8) as u8 & 3),
            vimp_proto::NODE_FUEL => vimp_proto::fuel(self.rng.f() as f32),
            vimp_proto::NODE_UNSEEN => vimp_proto::unseen(r & 1 != 0, (r >> 8) as u8),
            vimp_proto::NODE_CONTROLS => vimp_proto::controls(self.rng.f() as f32, self.rng.f() as f32, 0.0, 0.0),
            vimp_proto::NODE_VEHSTATE => (0..11).map(|k| if k == 6 { 0 } else { (r >> (k % 8 * 7)) as u8 }).collect(),
            _ => (0..200).map(|k| (r >> (k % 57)) as u8).collect(),
        }
    }

    fn say(&mut self, i: usize, net: u16, node: u8) -> Vec<u8> {
        let data = self.data(node);
        self.w.cl[i].set_node_after(net, node, data.clone());
        data
    }

    /// Hellos, claims, poses: what a game does by itself, 20 times a second.
    fn games(&mut self) {
        if self.w.now % 50 != 0 {
            return;
        }
        for i in self.alive() {
            let (id, l) = (self.w.id(i), self.w.local(i));
            if self.who[i].greeted != Some(self.w.cl[i].session) {
                self.who[i].greeted = Some(self.w.cl[i].session);
                (self.who[i].wants, self.who[i].drives) = (None, None);
                let c = &mut self.w.cl[i];
                c.hello_net(self.caps);
                c.hello_vehicles();
                c.send_blob(blob::KIND_HELLO_NPCS, &[]);
                for node in OF_PLAYERS {
                    self.say(i, id, node);
                }
                for kind in [ENTITY_VEHICLE, ENTITY_PED] {
                    self.local += 1;
                    self.w.cl[i].claim(if kind == ENTITY_PED { 0x1000 + self.local } else { 1 + self.local % 250 }, kind);
                }
            }
            let b = &mut self.who[i];
            if self.w.now < b.walks_until {
                for k in 0..2 {
                    b.pose.pos[k] += b.pose.vel[k] * 0.05;
                }
            } else {
                (b.pose.vel, b.pose.flags) = ([0.0; 3], b.pose.flags & (1 << 5));
            }
            let pose = b.pose;
            self.w.cl[i].send_move(id, pose, l);
            let owned = self.owned(i);
            if let Some(car) = self.who[i].wants.filter(|c| owned.contains(c)) {
                (self.who[i].wants, self.who[i].drives) = (None, Some(car));
                self.w.cl[i].set_node(id, NODE_VEHICLE, vimp_proto::vehicle(car, -1));
            }
            for net in owned {
                let Some(kind) = self.kind(net) else { continue };
                let new = !self.things.contains_key(&net);
                let at = self.things.entry(net).or_insert(pose);
                if self.who[i].drives == Some(net) {
                    *at = pose;
                }
                at.vel = if self.who[i].drives == Some(net) { pose.vel } else { [0.0; 3] };
                let at = *at;
                if kind == ENTITY_VEHICLE {
                    self.w.cl[i].send_vehicle_move(net, at, l);
                } else {
                    self.w.cl[i].send_move(net, at, l);
                }
                if new {
                    for node in if kind == ENTITY_VEHICLE { &OF_CARS[..] } else { &OF_PEOPLE[..] } {
                        self.say(i, net, *node);
                    }
                }
            }
        }
    }

    fn run(&mut self, ms: u64) {
        let end = self.w.now + ms;
        while self.w.now < end {
            self.games();
            self.w.frame();
        }
    }

    /// Something happens to player `i`.
    fn act(&mut self, i: usize) {
        let id = self.w.id(i);
        let owned = self.owned(i);
        match self.pick(100) {
            // Walks (or drives) a little, and stops.
            0..=34 => {
                let a = self.rng.f() as f32 * std::f32::consts::TAU;
                let until = self.w.now + 200 + self.rng.next_u64() % 1_500;
                let b = &mut self.who[i];
                let centre = STREETS[b.street];
                let back = (b.pose.pos[0] - centre).hypot(b.pose.pos[1]) > 80.0;
                let (x, y) = if back { (centre - b.pose.pos[0], -b.pose.pos[1]) } else { (a.cos(), a.sin()) };
                let d = x.hypot(y).max(0.01);
                (b.pose.vel, b.pose.heading, b.walks_until) = ([x / d * 6.0, y / d * 6.0, 0.0], a, until);
                b.pose.flags = b.pose.flags & (1 << 5) | 2;
            }
            35..=59 => {
                let node = OF_PLAYERS[self.pick(OF_PLAYERS.len())];
                self.say(i, id, node);
            }
            60..=74 if !owned.is_empty() => {
                let net = owned[self.pick(owned.len())];
                let node = if self.kind(net) == Some(ENTITY_PED) { OF_PEOPLE[self.pick(2)] } else { OF_CARS[self.pick(4)] };
                self.say(i, net, node);
            }
            // To the other street, on foot or with the car.
            75..=80 => {
                let street = 1 - self.who[i].street;
                let to = self.spot(street);
                let b = &mut self.who[i];
                (b.street, b.pose.pos, b.walks_until) = (street, to.pos, 0);
            }
            // Out of the car it drives, or to the wheel of one that stands in its street.
            81..=91 => {
                if self.who[i].drives.take().is_some() {
                    self.who[i].pose.flags &= !(1 << 5);
                    self.w.cl[i].set_node(id, NODE_VEHICLE, vimp_proto::vehicle(0, 0));
                    return;
                }
                let me = self.who[i].pose;
                let cars: Vec<u16> = self.w.cl[i].remotes.iter().filter(|(_, r)| r.kind == ENTITY_VEHICLE).map(|(&n, _)| n).collect();
                let free = cars.into_iter().find(|c| {
                    self.w.core.seat_holder(*c, -1).is_none() && self.things.get(c).is_some_and(|at| at.dist2(&me) < 120.0 * 120.0)
                });
                if let Some(car) = free {
                    let at = self.things[&car].pos;
                    let b = &mut self.who[i];
                    (b.pose.pos, b.pose.flags, b.walks_until, b.wants) = (at, 1 << 5, 0, Some(car));
                    self.w.cl[i].request_seat(car, -1, true);
                }
            }
            92..=94 => {
                if let Some(net) = owned.into_iter().find(|n| self.kind(*n) == Some(ENTITY_PED)) {
                    let c = &mut self.w.cl[i];
                    c.send_blob(blob::KIND_NPC_RELEASE, &blob::npc_release(net));
                    // Its game forgets it at once.
                    c.mine.retain(|_, n| *n != net);
                    c.driving.remove(&net);
                }
            }
            95..=96 => {
                let bucket = 1 - self.w.core.player_bucket(id).unwrap_or(0).clamp(0, 1);
                self.w.core.set_player_routing_bucket(id, bucket);
            }
            // Its game starts over on the same address, or is closed and somebody else comes.
            // (Only with a session token: without one, what is still on its way for the old start gets into the new one.)
            97 if self.w.cl[i].session_token != 0 => self.w.cl[i].rejoin(),
            98 => {
                let b = self.w.cl[i].bye();
                let now = self.w.now;
                self.w.net.send(now, i + 1, super::SERVER, b);
                self.w.dead[i] = true;
                self.join();
            }
            _ => {}
        }
    }

    /// Nothing new: everybody stands, until no car or person has changed hands for 6 s (a hand-over takes 5).
    fn settle(&mut self) {
        for b in &mut self.who {
            b.walks_until = 0;
        }
        let owners = |t: &Town| t.w.core.entity_views().iter().map(|v| (v.net, v.owner)).collect::<Vec<_>>();
        let (mut was, mut since) = (owners(self), self.w.now);
        for _ in 0..600 {
            self.run(100);
            let is = owners(self);
            if is != was {
                (was, since) = (is, self.w.now);
            }
            if self.w.now - since >= 6_000 {
                return;
            }
        }
        panic!("cars and people still change hands after a minute: {:?}", self.w.core.log.iter().rev().take(12).collect::<Vec<_>>());
    }

    /// Every way in which a game's world is not the server's.
    fn differences(&self) -> Vec<String> {
        let mut out = Vec::new();
        let core = &self.w.core;
        for i in self.alive() {
            let (c, id) = (&self.w.cl[i], self.w.id(i));
            let Some((_, me)) = core.entity_held(id).and_then(|h| h.pose) else {
                out.push(format!("{id}: the server has no pose of it"));
                continue;
            };
            for v in core.entity_views() {
                let net = v.net;
                let held = core.entity_held(net).unwrap();
                let Some((_, pose)) = held.pose else { continue };
                let what = format!("{id} sees {} {net} of {}", ["?", "player", "car", "person"][held.kind as usize], held.owner);
                if held.owner == id {
                    if c.remotes.contains_key(&net) {
                        out.push(format!("{what}: a copy of its own"));
                    }
                    if net != id && !self.owned(i).contains(&net) {
                        out.push(format!("{what}: its own, and it does not know"));
                    }
                    continue;
                }
                let d = me.dist2(&pose).sqrt();
                let (here, there) = (v.bucket == core.player_bucket(id).unwrap() && d <= NEAR, v.bucket != core.player_bucket(id).unwrap() || d > FAR);
                let r = match c.remotes.get(&net) {
                    Some(_) if there => {
                        out.push(format!("{what}: still there, {d:.0} m away"));
                        continue;
                    }
                    None if here => {
                        out.push(format!("{what}: missing, {d:.0} m away"));
                        continue;
                    }
                    Some(r) if here => r,
                    _ => continue,
                };
                if r.kind != held.kind {
                    out.push(format!("{what}: as kind {}", r.kind));
                }
                if r.owner != held.owner {
                    out.push(format!("{what}: as {}'s", r.owner));
                }
                match r.timeline.len().checked_sub(1).and_then(|n| r.timeline.nth(n)) {
                    None => out.push(format!("{what}: with no pose")),
                    Some((_, p)) if !same(&p, &pose) => out.push(format!("{what}: at {:?} {:.3}, not {:?} {:.3}", p.pos, p.heading, pose.pos, pose.heading)),
                    _ => {}
                }
                for (node, (version, data)) in held.nodes {
                    match r.nodes.get(node) {
                        None => out.push(format!("{what}: without node {node} (version {version})")),
                        Some((v, d)) if d != data => out.push(format!("{what}: node {node} version {v}, not {version}")),
                        _ => {}
                    }
                }
                if let Some(node) = r.nodes.keys().find(|n| !held.nodes.contains_key(n)) {
                    out.push(format!("{what}: with node {node}, which the server has not"));
                }
                if held.kind == ENTITY_VEHICLE && core.seat_holder(net, -1) != c.seats.get(&(net, -1)).copied() {
                    out.push(format!("{what}: driven by {:?}, not {:?}", c.seats.get(&(net, -1)), core.seat_holder(net, -1)));
                }
            }
            for net in c.remotes.keys().filter(|n| core.entity_held(**n).is_none()) {
                out.push(format!("{id} sees {net}, which is gone"));
            }
        }
        out
    }

    /// What the server's log says of these entities.
    fn story(&self, nets: &BTreeSet<&str>) -> String {
        let of = |l: &&String| nets.iter().any(|n| l.contains(&format!("npc {n}:")) || l.contains(&format!("vehicle {n}:")) || l.contains(&format!("(id {n})")));
        self.w.core.log.iter().filter(of).map(|l| format!("  | {l}\n")).collect()
    }

    /// Runs until no game differs from the server; how long it took. Past `within` it fails, and says what differs.
    fn agree(&mut self, within: u64, when: &str, said: &Said) -> Result<u64, String> {
        let start = self.w.now;
        loop {
            let mut d = self.unheard(said);
            d.extend(self.differences());
            if d.is_empty() {
                return Ok(self.w.now - start);
            }
            if self.w.now - start >= within {
                let of: BTreeSet<&str> = d.iter().filter_map(|l| l.split(' ').nth(3)).collect();
                return Err(format!("{when}, {within} ms later: {} differences\n{}\n{}", d.len(), d[..d.len().min(20)].join("\n"), self.story(&of)));
            }
            self.run(50);
        }
    }

    /// What an owner said that the server does not hold.
    fn unheard(&self, said: &Said) -> Vec<String> {
        let kept = |net: u16, node: u8, data: &Vec<u8>| self.w.core.entity_held(net).and_then(|h| h.nodes.get(&node)).is_some_and(|n| n.1 == *data);
        said.iter().filter(|((net, node), data)| !kept(*net, *node, data)).map(|((net, node), _)| format!("server holds of {net} : not node {node} as its owner said it last")).collect()
    }

    /// Every owner says every node of what it owns once more.
    fn last_words(&mut self) -> Said {
        let mut said = BTreeMap::new();
        for i in self.alive() {
            let id = self.w.id(i);
            for node in OF_PLAYERS {
                said.insert((id, node), self.say(i, id, node));
            }
            for net in self.owned(i) {
                for node in if self.kind(net) == Some(ENTITY_PED) { &OF_PEOPLE[..] } else { &OF_CARS[..] } {
                    said.insert((net, *node), self.say(i, net, *node));
                }
            }
        }
        said
    }
}

/// The same place, as near as the quantized pose tells it.
fn same(a: &Pose, b: &Pose) -> bool {
    let turn = (a.heading - b.heading).rem_euclid(std::f32::consts::TAU);
    let near = |x: &[f32], y: &[f32], e: f32| x.iter().zip(y).all(|(x, y)| (x - y).abs() <= e);
    near(&a.pos, &b.pos, 0.002) && near(&a.vel, &b.vel, 0.006) && near(&a.rot, &b.rot, 0.006) && a.flags == b.flags && turn.min(std::f32::consts::TAU - turn) <= 0.006
}

/// `secs` of a busy town, then the two promises. How long each took, or what differs.
fn busy_town(cond: Conditions, caps: u8, seed: u64, secs: u64) -> Result<[u64; 2], String> {
    let mut t = Town::new(cond, caps, seed);
    // Every other bad line also stops for a moment now and then, and all of it comes at once.
    t.w.net.stall = (cond.loss > 0.0 && seed % 2 == 0).then_some((9_000, 1_200));
    for _ in 0..8 {
        t.join();
        t.run(300);
    }
    let end = t.w.now + secs * 1_000;
    while t.w.now < end {
        t.run(50);
        for i in t.alive() {
            if t.rng.chance(0.1) {
                t.act(i);
            }
        }
    }
    t.settle();
    assert_eq!(t.alive().len(), 8, "seed {seed}: somebody never got in");
    let first = t.agree(3_000, &format!("seed {seed}, settled"), &Said::new())?;
    let said = t.last_words();
    let second = t.agree(6_000, &format!("seed {seed}, after the last words"), &said)?;
    let copies: usize = t.alive().iter().map(|&i| t.w.cl[i].remotes.len()).sum();
    let hands = t.w.core.log.iter().filter(|l| l.contains("(epoch ")).count();
    assert!(copies > 0 && hands > 0, "seed {seed}: an empty town proves nothing");
    Ok([first, second])
}

/// Many towns, and every one that does not end up the same.
fn towns(cond: Conditions, caps: u8) {
    const TOWNS: u64 = 30;
    let all: Vec<_> = (1..=TOWNS).map(|seed| busy_town(cond, caps, seed, 30)).collect();
    let slowest = |k: usize| all.iter().flatten().map(|t| t[k]).max().unwrap_or(0);
    println!("the same as the server at most {} ms after settling, {} ms after the last words", slowest(0), slowest(1));
    let bad: Vec<_> = all.iter().filter_map(|t| t.as_ref().err()).map(String::as_str).collect();
    assert!(bad.is_empty(), "{} of {TOWNS} towns differ\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn everyone_ends_up_seeing_the_same_on_a_good_line() {
    towns(Conditions::PERFECT, CAPS);
}

#[test]
fn everyone_ends_up_seeing_the_same_on_a_bad_line() {
    towns(Conditions::bad(0.10), CAPS);
}

/// A game before HELLO_NET: no batches, no quantized poses, no pose in a player's introduction.
#[test]
fn everyone_ends_up_seeing_the_same_with_older_games() {
    towns(Conditions::bad(0.10), 0);
}

/// Its driver leaves in the moment another player comes near: the car waits for that player's game to have it. Given at
/// once, the new owner was never told what the car is, nor how far its nodes had been counted.
#[test]
fn a_car_waits_for_a_game_that_has_it() {
    // Whatever the moment between two looks at who is near (area_step).
    for wait in 0..60 {
        let mut w = World::new(Conditions::PERFECT, 1);
        let (a, b) = (w.add("Leaves"), w.add("Arrives"));
        for i in [a, b] {
            w.cl[i].hello_vehicles();
        }
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(500, |w| [(a, 0.0), (b, STREETS[1])].into_iter().for_each(|(i, x)| w.walk(i, at(x))));
        let car = w.cl[a].mine[&1];
        for full in [0.9, 0.8, 0.7] {
            w.cl[a].set_node(car, vimp_proto::NODE_FUEL, vimp_proto::fuel(full));
        }
        let drives = |w: &mut World, i: usize, me: f32| {
            w.walk(i, at(me));
            if w.now % 50 == 0 && (w.cl[i].mine.values().any(|&n| n == car) || w.cl[i].driving.contains_key(&car)) {
                let l = w.local(i);
                w.cl[i].send_vehicle_move(car, at(5.0), l);
            }
        };
        w.run(1_000 + wait * 10, |w| {
            drives(w, a, 0.0);
            w.walk(b, at(STREETS[1]));
        });
        let (id, l) = (w.id(b), w.local(b));
        w.cl[b].send_move(id, at(6.0), l);
        for datagram in w.cl[b].tick(l) {
            w.net.send(w.now, b + 1, super::SERVER, datagram);
        }
        let bye = w.cl[a].bye();
        w.net.send(w.now, a + 1, super::SERVER, bye);
        w.dead[a] = true;
        w.run(3_000, |w| drives(w, b, 6.0));
        assert_eq!(w.core.vehicle_owner(car).map(|o| o.0), Some(id), "{wait}: the one player near it has it in the end");
        let said = vimp_proto::fuel(0.2);
        w.cl[b].set_node_after(car, vimp_proto::NODE_FUEL, said.clone());
        w.run(500, |w| drives(w, b, 6.0));
        let held = w.core.entity_held(car).unwrap();
        assert_eq!(held.nodes[&vimp_proto::NODE_FUEL].1, said, "{wait}: what its new owner says of it is heard");
    }
}
