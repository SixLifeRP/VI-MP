// The two reliable lanes (NET_LANES; docs/PROTOCOL.md, proto/src/lanes.rs): the scripts (events, state bags, files, chat,
// logs) on the lane there always was, the sync (entities, nodes, events, seats, hits) on one of its own that waits for
// nothing of theirs. On the sync's an item waits only for what it follows: `back` items before it, or everything.
// Which item goes where, and what follows what, is written in testdata/lanes.txt, and both sides are held to it by a test.
#pragma once
#include <utility>

#include "wire.h"

namespace wire {

// Traffic of the scripts or of the server's upkeep. A new kind that changes what a copy does or shows is not.
inline bool isScriptBlob(uint8_t kind) {
    switch (kind) {
    case 2: case 3: case 4: case 5: case 6: case 7: case 8:  // EVENT, FILE, START, STOP, STATE, CONVAR, CHAT
    case 15: case 19: case 26: case 31:                      // LATENT, SYNC_REPORT, LOG, PLAYERS
    case 33: case 34: case 35: case 62: case 63:             // FILE_REF, FILE_WANT, FILE_KEY, FILE_KEY_SEALED, FILE_SEALED
    case 36: case 37: case 58: case 59:                      // RESMON_ASK, RESMON, DEVTOOLS_ASK, DEVTOOLS
    case 54: case 57: case 85:                               // INTEGRITY, STREAM_CHANGED, DAMAGE
        return true;
    default:
        return false;
    }
}
inline bool isScriptItem(const Item& it) { return it.kind == ITEM_BLOB && isScriptBlob(it.blobKind); }

// The order inside the sync lane (lanes.rs, Order): an item waits for the one before it on its chain, and one on no chain
// for everything before it, and everything after waits for it.
class Order {
public:
    static constexpr uint16_t kAll = 0, kNone = 0xFFFF;
    static constexpr uint32_t kWall = 0, kHits = 1;

    // The chain of an item, kWall for none: its entity's, or one of its own for a node that means nothing to the others of
    // its entity (CONTROLS, WANTED, LOOK, GRIME, TYPING, FUEL).
    static uint32_t chain(const Item& it) {
        const uint32_t net = static_cast<uint32_t>(it.net) << 16;
        switch (it.kind) {
        case ITEM_NODE:
            switch (it.node) {
            case 4: case 12: case 16: case 28: case 30: case 33:  // VEHICLE, CARRY, TRAFFIC, RIDE, TOW, HELD: of two entities
                return kWall;
            case 7: case 17: case 24: case 25: case 27: case 31:
                return net | 0x200u | it.node;
            default:
                return net | 0x100u;
            }
        case ITEM_EVENT:
            return it.event == EVENT_ENTER_VEHICLE || it.event == EVENT_LEAVE_VEHICLE ? kWall : net | 0x100u;
        case ITEM_BLOB:  // HIT, HURT, NPC_HIT, NPC_HURT
            return !it.more && (it.blobKind == 17 || it.blobKind == 18 || it.blobKind == 28 || it.blobKind == 29) ? kHits : kWall;
        default:
            return kWall;
        }
    }
    uint16_t back(uint32_t seq, const Item& it) {
        const uint32_t on = chain(it);
        if (on == kWall) {
            wall_ = seq;
            last_.clear();
            return kAll;
        }
        const auto at = last_.try_emplace(on, wall_).first;
        const uint32_t before = at->second;
        at->second = seq;
        return before == 0 || seq - before > kNone ? kNone : static_cast<uint16_t>(seq - before);
    }

private:
    uint32_t wall_ = 0;
    std::map<uint32_t, uint32_t> last_;
};

struct LaneAck { uint32_t upto = 0; uint64_t mask = 0; };

// The flags of a REL_LANES or an ACK_LANES: its items are of the sync lane, which acks follow, whether these have their
// masks (without them nothing came past a gap), and whether the items wait for something on the other lane.
enum : uint8_t { LANE_SYNC = 1 << 0, LANE_ACK_SCRIPTS = 1 << 1, LANE_ACK_SYNC = 1 << 2, LANE_MASKS = 1 << 3, LANE_AFTER = 1 << 4 };

struct LaneAcks {
    bool haveScripts = false, haveSync = false;
    LaneAck scripts, sync;

    // How both messages begin. `after`: what the items wait for on the other lane (0: nothing).
    void write(Writer& w, bool syncItems, uint32_t after) const {
        const bool masks = (haveScripts && scripts.mask) || (haveSync && sync.mask);
        w.put<uint8_t>(static_cast<uint8_t>((syncItems ? LANE_SYNC : 0) | (haveScripts ? LANE_ACK_SCRIPTS : 0) | (haveSync ? LANE_ACK_SYNC : 0) |
                                            (masks ? LANE_MASKS : 0) | (after ? LANE_AFTER : 0)));
        for (const auto& [have, a] : {std::pair{haveScripts, scripts}, std::pair{haveSync, sync}}) {
            if (!have) continue;
            w.put<uint32_t>(a.upto);
            if (masks) w.put<uint64_t>(a.mask);
        }
        if (after) w.put<uint32_t>(after);
    }
    // `syncItems`, `after`: what is said of the items.
    void read(Reader& r, bool& syncItems, uint32_t& after) {
        const uint8_t flags = r.get<uint8_t>();
        syncItems = flags & LANE_SYNC;
        auto one = [&](uint8_t bit, bool& have, LaneAck& a) {
            have = flags & bit;
            if (!have) return;
            a.upto = r.get<uint32_t>();
            a.mask = flags & LANE_MASKS ? r.get<uint64_t>() : 0;
        };
        one(LANE_ACK_SCRIPTS, haveScripts, scripts);
        one(LANE_ACK_SYNC, haveSync, sync);
        after = flags & LANE_AFTER ? r.get<uint32_t>() : 0;
    }
};

// The receiving half of both lanes.
struct Incoming {
    RelRecv scripts, sync;
    bool lanes = false;  // the server takes ACK_LANES
    struct Got { Item item; bool sync; };

    // A REL or a REL_BATCH's item: of the lane there always was.
    std::vector<Got> onRel(uint32_t seq, Item it, uint64_t now = 0) {
        scripts.hold(seq, Order::kAll, 0, std::move(it));
        return release(now);
    }
    // A REL_LANES, from after its type. `acks`: for Outgoing::onAcks. Nothing is taken of one that is cut short.
    std::vector<Got> onLanes(Reader& r, LaneAcks& acks, uint64_t now = 0) {
        bool ofSync = false;
        uint32_t after = 0;
        acks.read(r, ofSync, after);
        const uint32_t first = r.get<uint32_t>();
        const uint8_t count = r.get<uint8_t>();
        struct One { uint32_t seq; uint16_t back; Item item; };
        std::vector<One> items;
        for (uint8_t i = 0; i < count && r.ok; ++i) {
            const uint32_t seq = first + r.get<uint16_t>();
            const uint16_t back = r.get<uint16_t>();
            items.push_back({seq, back, r.item()});
        }
        if (!r.ok) {
            acks = {};
            return {};
        }
        lanes = true;
        for (One& o : items) (ofSync ? sync : scripts).hold(o.seq, o.back, after, std::move(o.item));
        return release(now);
    }
    // The acks for a datagram that goes anyway: that of the sync each time, due or not, so one that was lost is made up for
    // by the next; that of the scripts when it is due or has a gap.
    LaneAcks acks() {
        LaneAcks a;
        scripts.ackWide(a.scripts.upto, a.scripts.mask);
        sync.ackWide(a.sync.upto, a.sync.mask);
        a.haveScripts = scripts.ackDue || a.scripts.mask;
        a.haveSync = a.sync.upto || a.sync.mask;
        scripts.ackDue = sync.ackDue = false;
        return a;
    }
    bool ackDue() const { return scripts.ackDue || sync.ackDue; }
    // An ACK, or an ACK_LANES.
    Writer ack() {
        if (!lanes) {
            scripts.ackDue = false;
            return scripts.ack();
        }
        Writer w(ACK_LANES);
        acks().write(w, false, 0);
        return w;
    }
    uint32_t items() const { return scripts.next - 1 + sync.next - 1; }

private:
    // An item of one lane can be what the other waited for.
    std::vector<Got> release(uint64_t now) {
        std::vector<Got> out;
        for (;;) {
            const size_t before = out.size();
            sync.release(scripts.next - 1, now, [&](Item&& it) { out.push_back({std::move(it), true}); });
            scripts.release(sync.next - 1, now, [&](Item&& it) { out.push_back({std::move(it), false}); });
            if (out.size() == before) return out;
        }
    }
};

// The sending half: one lane until the server takes two (split()).
struct Outgoing {
    RelSend scripts, sync;
    bool lanes = false;

    void setRto(bool on) { scripts.rtoMode = scripts.fastRetransmit = sync.rtoMode = sync.fastRetransmit = on; }
    // What was pushed before stays where it is; the new lane begins after it.
    void split() {
        if (lanes) return;
        lanes = true;
        fence_ = scripts.next - 1;
        sync.srtt = scripts.srtt;
        sync.rttvar = scripts.rttvar;
        forgetTheOneLane();
    }
    void push(const Item& it) {
        if (!lanes) {
            scripts.push(it);
        } else if (isScriptItem(it)) {
            scripts.push(it, Order::kAll, sync.next - 1);  // after all the sync there is, as on one lane
        } else {
            sync.push(it, order_.back(sync.next, it), fence_);
        }
    }
    size_t waitingScripts() const { return scripts.pending.size(); }
    size_t waitingSync() const { return lanes ? sync.pending.size() : scripts.pending.size(); }
    size_t waiting() const { return scripts.pending.size() + sync.pending.size(); }
    uint32_t resentSince() { return scripts.resentSince() + sync.resentSince(); }
    uint64_t resendAfter() const { return lanes ? sync.resendAfter() : scripts.resendAfter(); }
    double roundTrip() const { return lanes && sync.roundTrip() >= 0 ? sync.roundTrip() : scripts.roundTrip(); }

    // An ACK, or one that came with a snapshot or a REL_BATCH: of the lane there always was.
    void onAck(uint32_t upto, uint32_t mask, uint64_t now = 0) {
        scripts.onAck(upto, mask, now);
        forgetTheOneLane();
    }
    void onAcks(const LaneAcks& a, uint64_t now = 0) {
        if (a.haveScripts) {
            scripts.onAck(a.scripts.upto, a.scripts.mask, now);
            forgetTheOneLane();
        }
        if (a.haveSync && lanes) sync.onAck(a.sync.upto, a.sync.mask, now);
    }

    // Everything due, at most `max` items, with the acks `in` owes. `batch`: the server takes REL_BATCH.
    template <typename F> void flush(uint64_t now, size_t max, size_t maxBytes, bool batch, Incoming& in, F send) {
        if (lanes) {
            max -= pack(sync, true, now, max, maxBytes, in, send);
            pack(scripts, false, now, max, maxBytes, in, send);
        } else if (batch) {
            uint32_t upto = 0, mask = 0;
            in.scripts.ackPair(upto, mask);
            if (scripts.dueBatches(now, max, maxBytes, upto, mask, send) > 0) in.scripts.ackDue = false;
        } else {
            scripts.due(now, max, send);
        }
    }

private:
    Order order_;
    uint32_t fence_ = 0;  // the last item of the one lane before there were two, until all of that arrived

    void forgetTheOneLane() {
        if (scripts.pending.empty() || scripts.pending.begin()->first > fence_) fence_ = 0;
    }

    template <typename F> static size_t pack(RelSend& lane, bool isSync, uint64_t now, size_t max, size_t maxBytes, Incoming& in, F& send) {
        const auto picked = lane.pick(now, max);
        maxBytes = std::max<size_t>(maxBytes, 256);
        for (size_t i = 0; i < picked.size();) {
            const uint32_t first = picked[i].first, after = picked[i].second->after;
            Writer w(REL_LANES);
            in.acks().write(w, isSync, after);
            w.put<uint32_t>(first);
            const size_t countAt = w.b.size();
            w.put<uint8_t>(0);
            uint8_t count = 0;
            for (; i < picked.size() && count < 255; ++count, ++i) {
                const auto& [seq, e] = picked[i];
                if (count && (e->after != after || seq - first > 0xFFFF || w.b.size() + 4 + itemWireSize(e->item) > maxBytes)) break;
                w.put<uint16_t>(static_cast<uint16_t>(seq - first));
                w.put<uint16_t>(e->back);
                w.item(e->item);
            }
            w.b[countAt] = count;
            send(w);
        }
        return picked.size();
    }
};

}  // namespace wire
