//! Two reliable lanes in place of one (`blob::NET_LANES`), so that a lost item holds back only what depends on it.
//!
//! On the one lane of [`RelSend`] and [`RelRecv`] everything is in order: a shot waits for a chat line that was lost
//! before it, and one player's weapon for another player's. With both sides' word for it:
//!
//! - **Scripts** (`blob::is_script`: events, state bags, files, chat, logs) go on the lane there was. They still come
//!   after every sync item that went out before them, so a script event about a new vehicle finds it. No sync item waits
//!   for them.
//! - **Sync** (entities, nodes, events, seats, hits) gets a lane of its own, and on it a node or an event waits only for
//!   what it follows: see [`Order`]. What creates, removes or hands over an entity keeps its place among everything.
//!
//! The sender says what an item follows; the receiver only does as it is told, so the rules can change on one side.

use std::collections::HashMap;

use crate::{blob, Item, Msg, RelRecv, RelSend, NODE_CARRY, NODE_CONTROLS, NODE_FUEL, NODE_GRIME, NODE_HELD, NODE_LOOK, NODE_RIDE, NODE_TOW};
use crate::{EVENT_ENTER_VEHICLE, EVENT_LEAVE_VEHICLE, NODE_TRAFFIC, NODE_TYPING, NODE_VEHICLE, NODE_WANTED};

/// `back` of an item that waits for everything before it on its lane.
pub const WAITS_FOR_ALL: u16 = 0;
/// `back` of an item that waits for nothing on its lane.
pub const WAITS_FOR_NONE: u16 = u16::MAX;

/// Which of the two an item goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Scripts,
    Sync,
}

/// What arrived on one lane: everything up to `upto`, and bit i of `mask`: item `upto + 2 + i`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneAck {
    pub upto: u32,
    pub mask: u64,
}

/// The acks a datagram carries, of the lanes something came on since the last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Acks {
    pub scripts: Option<LaneAck>,
    pub sync: Option<LaneAck>,
}

impl Acks {
    /// Whether something came past a gap: only then do the masks go with them.
    pub(crate) fn have_masks(&self) -> bool {
        [self.scripts, self.sync].into_iter().flatten().any(|ack| ack.mask != 0)
    }

    /// Encoded byte length, without the byte of flags.
    fn wire_size(&self) -> usize {
        (if self.have_masks() { 12 } else { 4 }) * (usize::from(self.scripts.is_some()) + usize::from(self.sync.is_some()))
    }
}

/// An item on a lane. It is handed over once the item `back` before it was (see `WAITS_FOR_ALL`, `WAITS_FOR_NONE`).
#[derive(Debug, Clone, PartialEq)]
pub struct LaneItem {
    pub seq: u32,
    pub back: u16,
    pub item: Item,
}

/// The order inside a sync lane. Every item is on a chain and waits for the one before it there:
///
/// - a node or an event is on its entity's chain, so a shot comes after the weapon it was fired with. A node that means
///   nothing to the others of its entity (the stick, where someone looks) has a chain of its own;
/// - hits and hurts are on one chain;
/// - all else (an entity made, removed or handed over, a seat, whatever names two entities) waits for everything before
///   it, and everything after waits for it.
#[derive(Debug, Default)]
pub(crate) struct Order {
    /// The last item everything after it waits for (0: none yet).
    wall: u32,
    /// The last item of each chain since then.
    last: HashMap<Chain, u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Chain {
    Entity(u16),
    Node(u16, u8),
    Hits,
}

/// The chain an item is on; None: it waits for all, and all wait for it.
fn chain(item: &Item) -> Option<Chain> {
    match item {
        // These say something of two entities, or of who sits where.
        Item::Node { node: NODE_VEHICLE | NODE_CARRY | NODE_HELD | NODE_TOW | NODE_RIDE | NODE_TRAFFIC, .. } => None,
        Item::Event { event: EVENT_ENTER_VEHICLE | EVENT_LEAVE_VEHICLE, .. } => None,
        Item::Node { net, node: node @ (NODE_CONTROLS | NODE_LOOK | NODE_GRIME | NODE_TYPING | NODE_WANTED | NODE_FUEL), .. } => {
            Some(Chain::Node(*net, *node))
        }
        Item::Node { net, .. } | Item::Event { net, .. } => Some(Chain::Entity(*net)),
        Item::Blob { kind: blob::KIND_HIT | blob::KIND_HURT | blob::KIND_NPC_HIT | blob::KIND_NPC_HURT, more: false, .. } => Some(Chain::Hits),
        Item::Blob { .. } | Item::Entity { .. } | Item::PlayerBaseline { .. } | Item::Gone { .. } | Item::Claim { .. } => None,
    }
}

impl Order {
    /// How far back the item is that `item`, going out as `seq`, waits for.
    pub(crate) fn back(&mut self, seq: u32, item: &Item) -> u16 {
        let Some(chain) = chain(item) else {
            self.wall = seq;
            self.last.clear();
            return WAITS_FOR_ALL;
        };
        match self.last.insert(chain, seq).unwrap_or(self.wall) {
            0 => WAITS_FOR_NONE,
            // One so far back that it does not fit came long ago: the receiver holds 4096.
            before => u16::try_from(seq.wrapping_sub(before)).unwrap_or(WAITS_FOR_NONE),
        }
    }
}

/// The sending half: one lane until both sides know of two (`split`).
#[derive(Debug, Default)]
pub struct Outgoing {
    /// The lane of the scripts, and of everything until there are two.
    scripts: RelSend,
    sync: Option<Box<RelSend>>,
    /// The other side takes two lanes; they begin when no sync blob is half sent on the one.
    wanted: bool,
}

impl Outgoing {
    /// The other side takes two lanes (`NET_LANES`). What waits moves to its own; what is on its way stays, and the new
    /// lane begins after it.
    pub fn split(&mut self) {
        self.wanted = true;
        if self.sync.is_some() || self.scripts.blob_open.is_some_and(|kind| !blob::is_script(kind)) {
            return;
        }
        let one = &mut self.scripts;
        let mut sync = RelSend {
            order: Some(Order::default()),
            after: one.next.wrapping_sub(1),
            resend_ms: one.resend_ms,
            min_resend_ms: one.min_resend_ms,
            adaptive: one.adaptive,
            rto_mode: one.rto_mode,
            fast_retransmit: one.fast_retransmit,
            srtt: one.srtt,
            rttvar: one.rttvar,
            ..RelSend::default()
        };
        let mut waiting = std::mem::take(&mut one.unsent);
        while let Some(item) = waiting.pop() {
            if lane_of(&item) == Lane::Sync { &mut sync } else { &mut *one }.push(item);
        }
        for item in std::mem::take(&mut one.bulk) {
            if lane_of(&item) == Lane::Sync {
                sync.push(item);
            } else {
                one.bulk.push_back(item);
            }
        }
        self.sync = Some(Box::new(sync));
        self.forget_the_one_lane();
    }

    /// Once all that went on the one lane arrived, the sync no longer has to say that it comes after it.
    fn forget_the_one_lane(&mut self) {
        if let Some(sync) = &mut self.sync {
            if self.scripts.flight.first_key_value().is_none_or(|(&oldest, _)| oldest > sync.after) {
                sync.after = 0;
            }
        }
    }

    /// Whether there are two lanes.
    pub fn is_split(&self) -> bool {
        self.sync.is_some()
    }

    fn lane_for(&mut self, item: &Item) -> &mut RelSend {
        match &mut self.sync {
            Some(sync) if lane_of(item) == Lane::Sync => sync,
            _ => &mut self.scripts,
        }
    }

    /// See `RelSend::push`.
    pub fn push(&mut self, item: Item) {
        self.lane_for(&item).push(item);
    }

    /// See `RelSend::push_bulk`.
    pub fn push_bulk(&mut self, items: Vec<Item>) {
        if let Some(first) = items.first() {
            self.lane_for(first).push_bulk(items);
        }
    }

    /// See `RelSend::push_ahead`.
    pub fn push_ahead(&mut self, item: Item) {
        self.lane_for(&item).push_ahead(item);
    }

    /// See `RelSend::void_blobs`.
    pub fn void_blobs(&mut self, kind: u8) {
        self.scripts.void_blobs(kind);
        if let Some(sync) = &mut self.sync {
            sync.void_blobs(kind);
        }
    }

    /// Whether a small sync blob pushed now would wait behind big ones.
    pub fn sync_waits_for_bulk(&self) -> bool {
        self.sync.is_none() && self.scripts.bulk_waiting() > 0
    }

    /// Sync items queued or on their way.
    pub fn unacked_sync(&self) -> usize {
        self.sync.as_ref().map_or_else(|| self.scripts.unacked(), |sync| sync.unacked())
    }

    /// Script items queued or on their way.
    pub fn unacked_scripts(&self) -> usize {
        self.scripts.unacked()
    }

    /// Items queued or on their way.
    pub fn unacked(&self) -> usize {
        self.scripts.unacked() + self.sync.as_ref().map_or(0, |sync| sync.unacked())
    }

    /// See `RelSend::round_trip`.
    pub fn round_trip(&self) -> Option<f64> {
        self.sync.as_ref().and_then(|sync| sync.round_trip()).or_else(|| self.scripts.round_trip())
    }

    /// Items that went out more than once.
    pub fn resent(&self) -> u64 {
        self.scripts.resent + self.sync.as_ref().map_or(0, |sync| sync.resent)
    }

    /// How an item is sent again (see `RelSend`).
    pub fn set_rto(&mut self, rto_mode: bool, fast_retransmit: bool) {
        for lane in std::iter::once(&mut self.scripts).chain(self.sync.as_deref_mut()) {
            (lane.rto_mode, lane.fast_retransmit) = (rto_mode, fast_retransmit);
        }
    }

    /// `rto_mode` and `fast_retransmit`.
    pub fn rto(&self) -> (bool, bool) {
        (self.scripts.rto_mode, self.scripts.fast_retransmit)
    }

    /// The pace of the big blobs: bytes a second (0: none), and how many pieces may be on their way (see `RelSend`).
    pub fn set_bulk_pace(&mut self, bps: u64, window: usize) {
        (self.scripts.bulk_bps, self.scripts.bulk_window) = (bps, window);
    }

    /// Whether a flush at `now` could send anything (see `RelSend::has_work`).
    pub fn has_work(&self, now: u64) -> bool {
        self.scripts.has_work(now) || self.sync.as_ref().is_some_and(|sync| sync.has_work(now))
    }

    /// An ACK, or one that came with a snapshot or a REL_BATCH: of the lane there was.
    pub fn on_ack_at(&mut self, upto: u32, mask: u32, now: u64) {
        self.scripts.on_ack_at(upto, mask, now);
        self.forget_the_one_lane();
    }

    /// The acks of a REL_LANES or an ACK_LANES.
    pub fn on_acks(&mut self, acks: Acks, now: u64) {
        if let Some(LaneAck { upto, mask }) = acks.scripts {
            self.scripts.on_ack_wide(upto, mask, now);
            self.forget_the_one_lane();
        }
        if let (Some(LaneAck { upto, mask }), Some(sync)) = (acks.sync, &mut self.sync) {
            sync.on_ack_wide(upto, mask, now);
        }
    }

    /// What to send at `now`, at most `max` items in datagrams of `max_bytes`, with the acks `incoming` owes. `batch`: the
    /// other side takes REL_BATCH (`NET_BATCH`).
    pub fn flush(&mut self, now: u64, max: usize, max_bytes: usize, batch: bool, incoming: &mut Incoming) -> Vec<Msg> {
        if self.wanted && self.sync.is_none() {
            self.split();
        }
        let Some(sync) = &mut self.sync else {
            if !batch {
                return self.scripts.due(now, max);
            }
            let LaneAck { upto, mask } = incoming.scripts.lane_ack();
            // Only the first 32 fit; the others are said by a later ack.
            let out = self.scripts.due_batches(now, max, max_bytes, upto, mask as u32);
            if !out.is_empty() {
                incoming.scripts.clear_ack_due();
            }
            return out;
        };
        let mut out = Vec::new();
        let due = if sync.has_work(now) { sync.collect_due(now, max) } else { Vec::new() };
        let room = max - due.len();
        pack(Lane::Sync, due, max_bytes, incoming, &mut out);
        // Scripts come after the sync that was queued before them: not while some of it has yet to go out.
        if sync.unsent.is_empty() && room > 0 && self.scripts.has_work(now) {
            self.scripts.after = sync.next.wrapping_sub(1);
            pack(Lane::Scripts, self.scripts.collect_due(now, room), max_bytes, incoming, &mut out);
        }
        out
    }
}

fn lane_of(item: &Item) -> Lane {
    match item {
        Item::Blob { kind, .. } if blob::is_script(*kind) => Lane::Scripts,
        _ => Lane::Sync,
    }
}

/// An item to send now, as `RelSend::collect_due` gives it.
#[derive(Debug)]
pub(crate) struct Due {
    pub(crate) seq: u32,
    pub(crate) back: u16,
    pub(crate) after: u32,
    pub(crate) item: Item,
}

/// Packs `due` into REL_LANES datagrams, each with the acks as they are now.
fn pack(lane: Lane, due: Vec<Due>, max_bytes: usize, incoming: &mut Incoming, out: &mut Vec<Msg>) {
    let max_bytes = max_bytes.max(256);
    let mut size = 0;
    for Due { seq, back, after: due_after, item } in due {
        let need = 4 + item.wire_size();
        if let Some(Msg::RelLanes { lane: l, after, items, .. }) = out.last_mut() {
            // `size` is of a datagram begun in this call.
            let first = items[0].seq;
            if size > 0 && *l == lane && *after == due_after && items.len() < 255 && size + need <= max_bytes && seq.wrapping_sub(first) <= u32::from(u16::MAX) {
                size += need;
                items.push(LaneItem { seq, back, item });
                continue;
            }
        }
        let acks = incoming.acks();
        size = HEADER + acks.wire_size() + if due_after == 0 { 0 } else { 4 } + need;
        out.push(Msg::RelLanes { acks, lane, after: due_after, items: vec![LaneItem { seq, back, item }] });
    }
}

/// A REL_LANES without its acks, `after` and items: magic, type, flags, first number, count.
const HEADER: usize = 2 + 1 + 1 + 4 + 1;

/// The receiving half.
#[derive(Debug, Default)]
pub struct Incoming {
    scripts: RelRecv,
    sync: RelRecv,
    /// The other side takes ACK_LANES.
    lanes: bool,
}

impl Incoming {
    /// The other side takes two lanes (`NET_LANES`): acks go as ACK_LANES.
    pub fn split(&mut self) {
        self.lanes = true;
    }

    /// A REL: the items now ready, in order.
    pub fn on_rel(&mut self, seq: u32, item: Item) -> Vec<(Lane, Item)> {
        self.scripts.hold(LaneItem { seq, back: WAITS_FOR_ALL, item }, 0);
        self.release()
    }

    /// A REL_BATCH.
    pub fn on_batch(&mut self, items: Vec<(u32, Item)>) -> Vec<(Lane, Item)> {
        for (seq, item) in items {
            self.scripts.hold(LaneItem { seq, back: WAITS_FOR_ALL, item }, 0);
        }
        self.release()
    }

    /// The items of a REL_LANES.
    pub fn on_lane(&mut self, lane: Lane, after: u32, items: Vec<LaneItem>) -> Vec<(Lane, Item)> {
        self.lanes = true;
        let to = if lane == Lane::Sync { &mut self.sync } else { &mut self.scripts };
        for item in items {
            to.hold(item, after);
        }
        self.release()
    }

    /// Everything that waits for nothing any more. An item of one lane can be what the other waited for.
    fn release(&mut self) -> Vec<(Lane, Item)> {
        let mut out = Vec::new();
        loop {
            let before = out.len();
            self.sync.release(self.scripts.upto(), |item| out.push((Lane::Sync, item)));
            self.scripts.release(self.sync.upto(), |item| out.push((Lane::Scripts, item)));
            if out.len() == before {
                return out;
            }
        }
    }

    /// The acks for a datagram that goes anyway. That of the sync is said again each time, due or not: one that was lost
    /// is made up for by the next, and so is the news of a gap. That of the scripts only when it is due, or has a gap.
    fn acks(&mut self) -> Acks {
        let due = std::mem::take(&mut self.scripts.ack_due);
        self.sync.ack_due = false;
        let (scripts, sync) = (self.scripts.lane_ack(), self.sync.lane_ack());
        Acks { scripts: (due || scripts.mask != 0).then_some(scripts), sync: (sync != LaneAck { upto: 0, mask: 0 }).then_some(sync) }
    }

    /// The ack a snapshot can carry, if one is owed. There is no room in it for those of two lanes.
    pub fn take_snapshot_ack(&mut self) -> Option<(u32, u32)> {
        (!self.lanes && std::mem::take(&mut self.scripts.ack_due)).then(|| self.scripts.ack_pair())
    }

    /// The last ack of the one lane, again.
    pub fn ack_pair(&self) -> (u32, u32) {
        self.scripts.ack_pair()
    }

    /// An ACK or an ACK_LANES, if anything arrived since the last one.
    pub fn take_ack(&mut self) -> Option<Msg> {
        if !self.lanes {
            return self.scripts.take_ack();
        }
        (self.scripts.ack_due || self.sync.ack_due).then(|| Msg::AckLanes(self.acks()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Conditions, Rng, SimNet};
    use crate::{EVENT_SHOOT, NODE_MOTION, NODE_WEAPON};

    fn node(net: u16, node: u8, version: u16) -> Item {
        Item::Node { net, node, version, data: vec![0; 4] }
    }
    fn event(net: u16, t: u32) -> Item {
        Item::Event { net, t, event: EVENT_SHOOT, data: vec![0; 4] }
    }
    fn blob(kind: u8, more: bool, n: u32) -> Item {
        Item::Blob { kind, more, data: n.to_le_bytes().to_vec() }
    }

    fn two_lanes() -> (Outgoing, Incoming) {
        let (mut tx, mut rx) = (Outgoing::default(), Incoming::default());
        tx.split();
        rx.split();
        (tx, rx)
    }

    /// Each item in a datagram of its own.
    fn send(tx: &mut Outgoing, now: u64, items: Vec<Item>) -> Vec<Msg> {
        let mut none = Incoming::default();
        items
            .into_iter()
            .flat_map(|item| {
                tx.push(item);
                tx.flush(now, 64, 1200, true, &mut none)
            })
            .collect()
    }

    /// What `rx` hands over of a datagram, as it comes off the wire.
    fn take(rx: &mut Incoming, m: &Msg) -> Vec<Item> {
        match Msg::decode(&m.encode()) {
            Some(Msg::RelLanes { lane, after, items, .. }) => rx.on_lane(lane, after, items).into_iter().map(|(_, item)| item).collect(),
            Some(Msg::RelBatch { items, .. }) => rx.on_batch(items).into_iter().map(|(_, item)| item).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_lost_chat_line_holds_back_the_scripts_but_not_a_shot() {
        let (mut tx, mut rx) = two_lanes();
        let sent = send(&mut tx, 0, vec![blob(blob::KIND_CHAT, false, 1), event(7, 1), blob(blob::KIND_EVENT, false, 2)]);
        assert_eq!(take(&mut rx, &sent[1]), [event(7, 1)]);
        assert_eq!(take(&mut rx, &sent[2]), []);
        assert_eq!(take(&mut rx, &sent[0]), [blob(blob::KIND_CHAT, false, 1), blob(blob::KIND_EVENT, false, 2)]);
    }

    #[test]
    fn a_lost_node_holds_back_its_own_player_only() {
        let (mut tx, mut rx) = two_lanes();
        let sent = send(&mut tx, 0, vec![node(1, NODE_WEAPON, 1), event(1, 1), event(2, 2)]);
        assert_eq!(take(&mut rx, &sent[1]), [], "their shot, after the weapon it was fired with");
        assert_eq!(take(&mut rx, &sent[2]), [event(2, 2)]);
        assert_eq!(take(&mut rx, &sent[0]), [node(1, NODE_WEAPON, 1), event(1, 1)]);
    }

    #[test]
    fn a_lost_stick_position_holds_back_no_shot() {
        let (mut tx, mut rx) = two_lanes();
        let sent = send(&mut tx, 0, vec![node(1, NODE_CONTROLS, 1), event(1, 1), node(1, NODE_CONTROLS, 2)]);
        assert_eq!(take(&mut rx, &sent[1]), [event(1, 1)]);
        assert_eq!(take(&mut rx, &sent[2]), [], "a newer stick waits for the older one");
        assert_eq!(take(&mut rx, &sent[0]).len(), 2);
    }

    #[test]
    fn an_entity_comes_before_what_is_said_of_it_and_after_what_was_said_before() {
        let (mut tx, mut rx) = two_lanes();
        let car = Item::Entity { net: 9, owner: 1, kind: 2, local: 0 };
        let sent = send(&mut tx, 0, vec![event(2, 1), car.clone(), node(9, NODE_MOTION, 1), blob(blob::KIND_EVENT, false, 1)]);
        assert_eq!(take(&mut rx, &sent[3]), [], "a script event about a car that has not come");
        assert_eq!(take(&mut rx, &sent[2]), []);
        assert_eq!(take(&mut rx, &sent[1]), []);
        assert_eq!(take(&mut rx, &sent[0]), [event(2, 1), car, node(9, NODE_MOTION, 1), blob(blob::KIND_EVENT, false, 1)]);
    }

    #[test]
    fn what_waits_for_the_other_lane_is_acked_and_not_sent_again() {
        let (mut tx, mut rx) = two_lanes();
        let sent = send(&mut tx, 0, vec![event(1, 1), blob(blob::KIND_CHAT, false, 1)]);
        assert_eq!(take(&mut rx, &sent[1]), []);
        assert_eq!(rx.take_ack(), Some(Msg::AckLanes(Acks { scripts: Some(LaneAck { upto: 1, mask: 0 }), sync: None })));
        assert_eq!(rx.take_ack(), None);
        assert_eq!(take(&mut rx, &sent[0]).len(), 2);
    }

    /// An ack that is lost, and the news of a gap in it, comes again with whatever goes next.
    #[test]
    fn every_datagram_says_again_what_arrived() {
        let (mut tx, mut rx) = two_lanes();
        rx.on_lane(Lane::Sync, 0, vec![LaneItem { seq: 1, back: WAITS_FOR_ALL, item: event(1, 1) }, LaneItem { seq: 3, back: WAITS_FOR_ALL, item: event(1, 3) }]);
        assert!(rx.take_ack().is_some() && rx.take_ack().is_none());
        for t in [10, 20] {
            tx.push(event(2, t));
            let sent = tx.flush(u64::from(t), 64, 1200, true, &mut rx);
            assert!(matches!(sent[0], Msg::RelLanes { acks: Acks { sync: Some(LaneAck { upto: 1, mask: 1 }), scripts: None }, .. }));
        }
    }

    #[test]
    fn a_hurt_goes_ahead_of_the_files_and_can_be_taken_back() {
        let (mut tx, mut rx) = two_lanes();
        tx.set_bulk_pace(1, 256);
        tx.push_bulk(blob::split(blob::KIND_FILE, &[1; 8000]));
        tx.push_ahead(blob(blob::KIND_HURT, false, 5));
        assert!(!tx.sync_waits_for_bulk());
        tx.void_blobs(blob::KIND_HURT);
        let sent = tx.flush(10, 64, 1200, true, &mut Incoming::default());
        assert_eq!(take(&mut rx, &sent[0]), [Item::Blob { kind: blob::KIND_HURT, more: false, data: vec![] }]);
    }

    /// The other side can say it takes two lanes while a sync blob is half sent on the one: its pieces stay together.
    #[test]
    fn two_lanes_begin_after_a_sync_blob_that_is_half_sent() {
        let (mut tx, mut rx, mut none) = (Outgoing::default(), Incoming::default(), Incoming::default());
        for item in [blob(blob::KIND_OWNER, true, 1), blob(blob::KIND_OWNER, false, 2), event(1, 3), blob(blob::KIND_CHAT, false, 4)] {
            tx.push(item);
        }
        let mut sent = tx.flush(0, 1, 1200, true, &mut none);
        tx.split();
        assert!(!tx.is_split());
        sent.extend(tx.flush(1, 1, 1200, true, &mut none));
        sent.extend(tx.flush(2, 64, 1200, true, &mut none));
        assert!(tx.is_split());
        assert_eq!(sent.len(), 4);
        assert_eq!(take(&mut rx, &sent[2]), [], "what goes on the new lane comes after what went on the one");
        let got: Vec<Item> = [0, 1, 3].into_iter().flat_map(|i| take(&mut rx, &sent[i])).collect();
        assert_eq!(got, [blob(blob::KIND_OWNER, true, 1), blob(blob::KIND_OWNER, false, 2), event(1, 3), blob(blob::KIND_CHAT, false, 4)]);
    }

    #[test]
    fn both_messages_round_trip_within_their_size() {
        let (mut tx, mut rx) = two_lanes();
        for i in 0..200u16 {
            tx.push(Item::Node { net: i % 9, node: i as u8, version: 1, data: vec![7; usize::from(i)] });
            tx.push(blob(blob::KIND_CHAT, false, u32::from(i)));
        }
        rx.on_lane(Lane::Sync, 0, vec![LaneItem { seq: 40, back: 3, item: event(1, 1) }]);
        rx.on_rel(1, event(1, 2));
        let sent = tx.flush(5, 1000, 700, true, &mut rx);
        assert!(matches!(&sent[0], Msg::RelLanes { acks: Acks { scripts: Some(LaneAck { upto: 1, mask: 0 }), sync: Some(LaneAck { upto: 0, mask }) }, .. } if *mask == 1 << 38));
        let mut items = 0;
        for m in &sent {
            let b = m.encode();
            assert!(b.len() <= 700, "{} bytes", b.len());
            assert_eq!(Msg::decode(&b).as_ref(), Some(m));
            if let Msg::RelLanes { items: i, .. } = m {
                items += i.len();
            }
        }
        assert_eq!(items, 400);
        let ack = Msg::AckLanes(Acks { scripts: None, sync: Some(LaneAck { upto: 9, mask: u64::MAX }) });
        assert_eq!(Msg::decode(&ack.encode()), Some(ack));
    }

    #[test]
    fn the_sync_says_it_follows_the_one_lane_only_until_that_arrived() {
        let mut tx = Outgoing::default();
        send(&mut tx, 1, vec![event(1, 1)]);
        tx.split();
        assert!(matches!(send(&mut tx, 2, vec![event(1, 2)])[..], [Msg::RelLanes { after: 1, .. }]));
        tx.on_ack_at(1, 0, 3);
        assert!(matches!(send(&mut tx, 4, vec![event(1, 3)])[..], [Msg::RelLanes { after: 0, .. }]));
    }

    /// The very bytes the client's test makes (client/lanes_test.cpp).
    #[test]
    fn the_bytes_are_those_of_the_client() {
        let acks = Acks { scripts: None, sync: Some(LaneAck { upto: 5, mask: 2 }) };
        let shot = Item::Event { net: 0x0102, t: 0x0304_0506, event: EVENT_SHOOT, data: vec![] };
        let sync = Msg::RelLanes { acks, lane: Lane::Sync, after: 0, items: vec![LaneItem { seq: 1, back: WAITS_FOR_NONE, item: shot }] };
        assert_eq!(sync.encode(), [&b"VM\x1c\x0d\x05\0\0\0\x02\0\0\0\0\0\0\0"[..], b"\x01\0\0\0\x01", b"\0\0\xff\xff\x04\x02\x01\x06\x05\x04\x03\x04\0"].concat());
        let chat = LaneItem { seq: 1, back: WAITS_FOR_ALL, item: blob(blob::KIND_CHAT, false, 1) };
        let acks = Acks { scripts: None, sync: Some(LaneAck { upto: 5, mask: 0 }) };
        let scripts = Msg::RelLanes { acks, lane: Lane::Scripts, after: 1, items: vec![chat] };
        assert_eq!(scripts.encode(), [&b"VM\x1c\x14\x05\0\0\0"[..], b"\x01\0\0\0\x01\0\0\0\x01", b"\0\0\0\0\x06\x08\0\x04\x01\0\0\0"].concat());
    }

    /// The rules are written down in both languages: `testdata/lanes.txt` holds them together.
    #[test]
    fn the_rules_are_those_of_the_client() {
        let mut rules: HashMap<String, Vec<u8>> = HashMap::new();
        for line in include_str!("../../testdata/lanes.txt").lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let words: Vec<&str> = line.split_whitespace().collect();
            rules.insert(words[..2].join(" "), words[2..].iter().map(|n| n.parse().unwrap()).collect());
        }
        assert_eq!(rules.len(), 5);
        let is = |rule: &str, n: u8| rules[rule].contains(&n);
        for n in 0..=255u8 {
            assert_eq!(blob::is_script(n), is("blob script", n), "blob {n}");
            assert_eq!(chain(&blob(n, false, 0)), is("blob hits", n).then_some(Chain::Hits), "blob {n}");
            let of = if is("node own", n) { Chain::Node(9, n) } else { Chain::Entity(9) };
            assert_eq!(chain(&node(9, n, 0)), (!is("node all", n)).then_some(of), "node {n}");
            let event = Item::Event { net: 9, t: 0, event: n, data: vec![] };
            assert_eq!(chain(&event), (!is("event all", n)).then_some(Chain::Entity(9)), "event {n}");
        }
    }

    /// Whatever a client says of the order, nothing is handed over twice and nothing panics.
    #[test]
    fn nonsense_about_the_order_does_no_harm() {
        let mut rng = Rng::new(3);
        let mut rx = Incoming::default();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20_000 {
            let r = rng.next_u64();
            let lane = if r & 1 == 0 { Lane::Sync } else { Lane::Scripts };
            let seq = (r >> 8) as u32 % 6000;
            let after = if r & 6 == 0 { (r >> 40) as u32 } else { 0 };
            let item = LaneItem { seq, back: (r >> 24) as u16, item: event(u16::from(lane == Lane::Sync), seq) };
            for (_, got) in rx.on_lane(lane, after, vec![item]) {
                let Item::Event { net, t, .. } = got else { unreachable!() };
                assert!(seen.insert((net, t)), "twice");
            }
        }
        assert!(seen.len() > 1000);
    }

    /// Whether `b`, sent after `a`, may only be handed over after it.
    fn follows(a: &Item, b: &Item) -> bool {
        match (lane_of(a), lane_of(b)) {
            (Lane::Scripts, Lane::Sync) => false,
            (_, Lane::Scripts) => true,
            _ => match (chain(a), chain(b)) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            },
        }
    }

    /// Everything arrives, once, and in every order that matters, over a bad network; two lanes begin on the way.
    #[test]
    fn everything_arrives_once_and_after_what_it_follows() {
        for (loss, seed) in [(0.1, 1), (0.1, 2), (0.3, 3), (0.3, 4), (0.3, 5)] {
            let mut net = SimNet::new(Conditions::bad(loss), seed);
            let mut rng = Rng::new(seed);
            let (mut tx, mut rx) = (Outgoing::default(), Incoming::default());
            tx.set_rto(true, true);
            // The number of each item is its version, its time or its body.
            let (mut sent, mut got): (Vec<Item>, Vec<Item>) = (Vec::new(), Vec::new());
            let mut now = 0;
            while sent.len() < 1500 || tx.unacked() > 0 {
                assert!(now < 120_000, "stuck: {} of {} came", got.len(), sent.len());
                if sent.len() < 1500 && now % 20 == 0 {
                    for _ in 0..4 {
                        let (n, who) = (sent.len() as u32 + 1, 1 + rng.next_u64() as u16 % 6);
                        let item = match rng.next_u64() % 20 {
                            0 => Item::Entity { net: who, owner: n as u16, kind: 1, local: 0 },
                            1 => node(who, NODE_VEHICLE, n as u16),
                            2 => blob(blob::KIND_OWNER, false, n),
                            3 => blob(blob::KIND_HURT, false, n),
                            4..=6 => blob(blob::KIND_EVENT, false, n),
                            7..=9 => node(who, NODE_CONTROLS, n as u16),
                            10..=13 => node(who, NODE_WEAPON, n as u16),
                            _ => event(who, n),
                        };
                        tx.push(item.clone());
                        sent.push(item);
                    }
                }
                if now == 1000 {
                    tx.split();
                    rx.split();
                }
                for m in tx.flush(now, 64, 1200, true, &mut Incoming::default()) {
                    net.send(now, 0, 1, m.encode());
                }
                for (_, to, b) in net.deliver(now) {
                    match Msg::decode(&b).unwrap() {
                        Msg::RelLanes { lane, after, items, .. } if to == 1 => got.extend(rx.on_lane(lane, after, items).into_iter().map(|(_, i)| i)),
                        Msg::RelBatch { items, .. } if to == 1 => got.extend(rx.on_batch(items).into_iter().map(|(_, i)| i)),
                        Msg::AckLanes(acks) => tx.on_acks(acks, now),
                        Msg::Ack { upto, mask } => tx.on_ack_at(upto, mask, now),
                        other => panic!("{other:?}"),
                    }
                }
                if let Some(ack) = rx.take_ack() {
                    net.send(now, 1, 0, ack.encode());
                }
                now += 10;
            }
            // A node can be missing, or go early in the place of an older one sent again: the last to come is the newest.
            let is_node = |i: &Item| matches!(i, Item::Node { .. });
            let mut place = HashMap::new();
            for (i, item) in got.iter().enumerate().filter(|(_, i)| !is_node(i)) {
                assert!(place.insert(format!("{item:?}"), i).is_none(), "twice: {item:?}");
            }
            let others: Vec<&Item> = sent.iter().filter(|i| !is_node(i)).collect();
            assert_eq!(place.len(), others.len());
            for (k, b) in others.iter().enumerate() {
                for a in others[..k].iter().filter(|a| follows(a, b)) {
                    assert!(place[&format!("{a:?}")] < place[&format!("{b:?}")], "loss {loss}, seed {seed}: {b:?} before {a:?}");
                }
            }
            let newest = |items: &[Item]| {
                let mut newest = HashMap::new();
                for i in items {
                    if let Item::Node { net, node, version, .. } = i {
                        newest.insert((*net, *node), *version);
                    }
                }
                newest
            };
            assert_eq!(newest(&got), newest(&sent), "loss {loss}, seed {seed}");
        }
    }
}
