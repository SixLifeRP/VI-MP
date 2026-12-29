//! The voice relay: who hears a frame of whose voice. Apart from the core, so that the server runs it on a thread of its
//! own (docs/SERVER-THREADS.md): that thread has a `Room`, what the core last said of who is where, and never waits for
//! the core. The core uses the same code for the frames it is given itself (the tests).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use vimp_proto::{Msg, VA_MUTED, VF_PROXIMITY};

use crate::{combat, LastSeen, MAX_VOICE_PER_S, MAX_VOICE_RANGE, VOICE_ACK_MS};

/// What the relay needs to know of a player, to speak and to hear.
#[derive(Clone, Debug)]
pub struct Ear {
    pub id: u16,
    pub addr: SocketAddr,
    /// Its session's token (0: none), and whether it showed it already: a datagram without it is then someone else's.
    pub token: u32,
    pub token_active: bool,
    pub bucket: i32,
    pub pos: Option<[f32; 3]>,
    /// Where the player it watches is (VimpSpectate).
    pub watched: Option<[f32; 3]>,
    /// The channel it is in (0: none) and the ones it listens to.
    pub channel: i32,
    pub listens: Arc<HashSet<i32>>,
    pub muted: bool,
    pub last_seen: LastSeen,
}

/// Every player, by id, as the core last said.
#[derive(Debug, Default)]
pub struct Room {
    ears: Vec<Ear>,
    by_addr: HashMap<SocketAddr, usize>,
}

impl Room {
    pub fn new(ears: Vec<Ear>) -> Room {
        let by_addr = ears.iter().enumerate().map(|(i, e)| (e.addr, i)).collect();
        Room { ears, by_addr }
    }

    fn at(&self, from: SocketAddr) -> Option<&Ear> {
        self.by_addr.get(&from).map(|&i| &self.ears[i])
    }
}

/// The room the core's thread puts there and the voice thread reads. The lock is held only to swap or copy a pointer.
#[derive(Clone, Default)]
pub struct Shared(Arc<Mutex<Arc<Room>>>);

impl Shared {
    pub fn put(&self, room: Room) {
        *self.0.lock().unwrap() = Arc::new(room);
    }

    pub fn get(&self) -> Arc<Room> {
        self.0.lock().unwrap().clone()
    }
}

/// One frame as it came (`Msg::Voice`).
pub struct Frame<'a> {
    pub seq: u16,
    pub flags: u8,
    pub range: f32,
    pub channels: &'a [i32],
    pub players: &'a [u16],
    pub data: Vec<u8>,
}

/// A speaker: the second it counts and the frames in it, and when it was last told what became of its voice.
#[derive(Default)]
struct Mic {
    window: (u64, u32),
    ack_at: u64,
}

#[derive(Default)]
pub struct Relay {
    mics: HashMap<u16, Mic>,
}

impl Relay {
    /// A datagram of the voice thread (`Msg::is_voice`). One of nobody in the room, or without its session's token,
    /// goes nowhere, as in `Core::on_datagram`.
    pub fn datagram(&mut self, room: &Room, from: SocketAddr, b: &[u8], now: u64, out: &mut Vec<(SocketAddr, Vec<u8>)>) {
        let Some(who) = room.at(from) else { return };
        let unwrapped = Msg::unwrap_token(b);
        let token = unwrapped.as_ref().map(|(t, _)| *t);
        let known = match token {
            Some(t) => who.token != 0 && t == who.token,
            None => who.token == 0 || !who.token_active,
        };
        if !known {
            return;
        }
        let Some(Msg::Voice { seq, flags, range, channels, players, data }) = Msg::decode(unwrapped.as_ref().map_or(b, |(_, b)| b)) else {
            return;
        };
        who.last_seen.touch(now);
        self.frame(room, from, now, Frame { seq, flags, range, channels: &channels, players: &players, data }, out);
    }

    /// A frame of the voice of the player at `from`, to the members of `channels` and those listening to them, to
    /// `players`, and with VF_PROXIMITY to everyone within `range` metres.
    pub fn frame(&mut self, room: &Room, from: SocketAddr, now: u64, f: Frame, out: &mut Vec<(SocketAddr, Vec<u8>)>) {
        let Some(me) = room.at(from) else { return };
        if self.mics.len() > 2 * room.ears.len() + 16 {
            self.mics.retain(|id, _| room.ears.binary_search_by_key(id, |e| e.id).is_ok());
        }
        let mic = self.mics.entry(me.id).or_default();
        let second = now / 1000;
        if mic.window.0 != second {
            mic.window = (second, 0);
        }
        mic.window.1 += 1;
        if mic.window.1 > MAX_VOICE_PER_S || f.data.is_empty() {
            return;
        }
        if me.muted {
            return mic.ack(me, now, f.seq, 0, VA_MUTED, out);
        }
        let range = f.range.clamp(0.0, MAX_VOICE_RANGE);
        let within = |b: Option<[f32; 3]>| me.pos.zip(b).is_some_and(|(a, b)| combat::dist(a, b) <= range);
        let mut to = Vec::new();
        for r in room.ears.iter().filter(|r| r.id != me.id) {
            let by_channel = f.channels.iter().any(|&c| c != 0 && (r.channel == c || r.listens.contains(&c)));
            // Nearness counts only within the speaker's routing bucket: a player in another one does not see the speaker,
            // so does not hear them either. A channel or a player the script names reaches across buckets (a call, a radio).
            let near = || f.flags & VF_PROXIMITY != 0 && r.bucket == me.bucket && r.pos.is_some() && (within(r.pos) || within(r.watched));
            if by_channel || f.players.contains(&r.id) || near() {
                to.push(r.addr);
            }
        }
        let heard_by = to.len().min(u16::MAX as usize) as u16;
        let m = Msg::VoiceFrom { from: me.id, seq: f.seq, range, data: f.data }.encode();
        out.extend(to.into_iter().map(|a| (a, m.clone())));
        mic.ack(me, now, f.seq, heard_by, 0, out);
    }
}

impl Mic {
    /// Tells a speaker that its voice arrives and how many players it went to, four times a second while it talks: its
    /// client shows it, so the speaker knows they are heard.
    fn ack(&mut self, me: &Ear, now: u64, seq: u16, heard_by: u16, flags: u8, out: &mut Vec<(SocketAddr, Vec<u8>)>) {
        if now.saturating_sub(self.ack_at) < VOICE_ACK_MS && self.ack_at != 0 {
            return;
        }
        self.ack_at = now;
        out.push((me.addr, Msg::VoiceAck { seq, heard_by, flags }.encode()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(n: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], n))
    }

    fn ear(id: u16, x: f32) -> Ear {
        Ear {
            id,
            addr: addr(id),
            token: 0,
            token_active: false,
            bucket: 0,
            pos: Some([x, 0.0, 0.0]),
            watched: None,
            channel: 0,
            listens: Arc::default(),
            muted: false,
            last_seen: LastSeen::default(),
        }
    }

    fn say(range: f32) -> Vec<u8> {
        Msg::Voice { seq: 1, flags: VF_PROXIMITY, range, channels: vec![], players: vec![], data: vec![1; 8] }.encode()
    }

    /// Who a datagram of `from` went to as voice.
    fn heard(room: &Room, from: u16, b: &[u8]) -> Vec<u16> {
        let mut out = Vec::new();
        Relay::default().datagram(room, addr(from), b, 1_000, &mut out);
        out.iter().filter(|(_, b)| matches!(Msg::decode(b), Some(Msg::VoiceFrom { .. }))).map(|(a, _)| a.port()).collect()
    }

    #[test]
    fn a_datagram_needs_the_token_of_its_session() {
        let mut ana = ear(1, 0.0);
        ana.token = 77;
        let room = |ana: &Ear| Room::new(vec![ana.clone(), ear(2, 5.0), ear(3, 50.0)]);
        let plain = say(10.0);
        assert!(Msg::is_voice(&plain) && Msg::is_voice(&Msg::wrap_token(77, &plain)));
        assert!(!Msg::is_voice(&Msg::Ping { t: 1 }.encode()) && !Msg::is_voice(b"VM"));
        assert_eq!(heard(&room(&ana), 1, &Msg::wrap_token(77, &plain)), [2]);
        assert_eq!(heard(&room(&ana), 1, &plain), [2], "it has not shown its token yet");
        assert!(heard(&room(&ana), 1, &Msg::wrap_token(78, &plain)).is_empty());
        ana.token_active = true;
        assert!(heard(&room(&ana), 1, &plain).is_empty(), "someone else at its address");
        assert!(heard(&room(&ana), 9, &plain).is_empty(), "nobody of the room");
        assert!(heard(&room(&ana), 2, &Msg::wrap_token(77, &plain)).is_empty(), "a token this session was never given");
    }

    #[test]
    fn talking_counts_as_being_there() {
        let room = Room::new(vec![ear(1, 0.0)]);
        Relay::default().datagram(&room, addr(1), &say(10.0), 7_000, &mut Vec::new());
        assert_eq!(room.ears[0].last_seen.elapsed(7_500), 500);
    }
}
