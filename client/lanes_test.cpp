// lanes_test: the two reliable lanes (lanes.h) without the game: what a lost datagram holds back and what it does not, that
// everything arrives once over a bad line, and that the rules are the ones of the server (testdata/lanes.txt).
//   g++ -std=c++17 -o lanes_test client/lanes_test.cpp && ./lanes_test   (from the root of the repository)
#include <cstdio>
#include <fstream>
#include <random>
#include <set>
#include <sstream>
#include <string>

#include "lanes.h"

using namespace wire;

static int failed = 0;
#define CHECK(c) \
    do { \
        if (!(c)) { \
            ++failed; \
            printf("FAIL line %d: %s\n", __LINE__, #c); \
        } \
    } while (0)

static Item event(uint16_t net, uint32_t t) {
    Item it;
    it.kind = ITEM_EVENT;
    it.net = net;
    it.t = t;
    it.event = EVENT_SHOOT;
    return it;
}
static Item node(uint16_t net, uint8_t kind, uint32_t n) {
    Item it;
    it.kind = ITEM_NODE;
    it.net = net;
    it.node = kind;
    it.version = static_cast<uint16_t>(n);
    it.t = 0;
    return it;
}
static Item blob(uint8_t kind, uint32_t n) {
    Item it;
    it.kind = ITEM_BLOB;
    it.blobKind = kind;
    it.more = 0;
    it.data.resize(4);
    std::memcpy(it.data.data(), &n, 4);
    return it;
}
static Item entity(uint16_t net, uint32_t n) {
    Item it;
    it.kind = ITEM_ENTITY;
    it.net = net;
    it.owner = static_cast<uint16_t>(n);
    it.entityKind = ENTITY_VEHICLE;
    return it;
}
// The number of an item of this test, wherever it is kept.
static uint32_t number(const Item& it) {
    uint32_t n = 0;
    switch (it.kind) {
    case ITEM_EVENT: return it.t;
    case ITEM_NODE: return it.version;
    case ITEM_BLOB: std::memcpy(&n, it.data.data(), 4); return n;
    default: return it.owner;
    }
}

using Bytes = std::vector<uint8_t>;

// A datagram as the game reads it: the numbers of what it hands over.
static std::vector<uint32_t> take(Incoming& in, Outgoing& out, const Bytes& b, uint64_t now) {
    Reader r{b.data() + 3, b.size() - 3};
    std::vector<uint32_t> got;
    auto keep = [&](std::vector<Incoming::Got> items) {
        for (const auto& g : items) got.push_back(number(g.item));
    };
    if (b[2] == REL_LANES) {
        LaneAcks acks;
        keep(in.onLanes(r, acks, now));
        out.onAcks(acks, now);
    } else if (b[2] == ACK_LANES) {
        LaneAcks acks;
        bool ofSync = false;
        uint32_t after = 0;
        acks.read(r, ofSync, after);
        CHECK(r.ok);
        out.onAcks(acks, now);
    } else if (b[2] == REL_BATCH) {
        const uint32_t upto = r.get<uint32_t>(), mask = r.get<uint32_t>();
        out.onAck(upto, mask, now);
        for (uint8_t n = r.get<uint8_t>(); n; --n) {
            const uint32_t seq = r.get<uint32_t>();
            keep(in.onRel(seq, r.item(), now));
        }
    } else if (b[2] == ACK) {
        const uint32_t upto = r.get<uint32_t>(), mask = r.get<uint32_t>();
        out.onAck(upto, mask, now);
    }
    return got;
}

static std::vector<Bytes> flush(Outgoing& out, Incoming& in, uint64_t now, size_t maxBytes = 1200) {
    std::vector<Bytes> sent;
    out.flush(now, 64, maxBytes, true, in, [&](const Writer& w) { sent.push_back(w.b); });
    return sent;
}

// Each item in a datagram of its own.
static std::vector<Bytes> apart(Outgoing& out, const std::vector<Item>& items) {
    std::vector<Bytes> sent;
    Incoming none;
    for (const Item& it : items) {
        out.push(it);
        for (Bytes& b : flush(out, none, 1)) sent.push_back(std::move(b));
    }
    return sent;
}

using Numbers = std::vector<uint32_t>;

static void whatALossHoldsBack() {
    Outgoing none;
    {   // A chat line is lost: the shot does not wait, the script event does.
        Outgoing out;
        Incoming in;
        out.split();
        const auto sent = apart(out, {blob(8, 1), event(7, 2), blob(2, 3)});
        CHECK((take(in, none, sent[1], 5) == Numbers{2}));
        CHECK(take(in, none, sent[2], 6).empty());
        CHECK((take(in, none, sent[0], 9) == Numbers{1, 3}));
        CHECK(in.scripts.stalls == 1 && in.scripts.stallMsMax == 3 && in.sync.stalls == 0);
    }
    {   // One player's weapon is lost: their shot waits, another's does not. The stick holds back nothing.
        Outgoing out;
        Incoming in;
        out.split();
        const auto sent = apart(out, {node(1, 3, 1), event(1, 2), event(2, 3), node(2, 7, 4), event(2, 5)});
        CHECK(take(in, none, sent[1], 5).empty());
        CHECK((take(in, none, sent[2], 5) == Numbers{3}));
        CHECK((take(in, none, sent[4], 5) == Numbers{5}));
        CHECK((take(in, none, sent[0], 5) == Numbers{1, 2}));
        CHECK((take(in, none, sent[3], 5) == Numbers{4}));
        CHECK(take(in, none, sent[3], 6).empty());
    }
    {   // A new car comes after what was before it, and what is said of it, by the sync or a script, after the car.
        Outgoing out;
        Incoming in;
        out.split();
        const auto sent = apart(out, {event(2, 1), entity(9, 2), node(9, 6, 3), blob(2, 4)});
        CHECK(take(in, none, sent[3], 5).empty() && take(in, none, sent[2], 5).empty() && take(in, none, sent[1], 5).empty());
        const LaneAcks a = in.acks();
        CHECK(a.haveScripts && a.scripts.upto == 1 && a.haveSync && a.sync.upto == 0 && a.sync.mask == 3);
        CHECK((take(in, none, sent[0], 5) == Numbers{1, 2, 3, 4}));
    }
    {   // What went before there were two lanes comes before what goes on the new one.
        Outgoing out;
        Incoming in;
        auto sent = apart(out, {blob(11, 1)});
        CHECK(sent[0][2] == REL_BATCH);
        out.split();
        const auto more = apart(out, {event(1, 2)});
        CHECK(more[0][2] == REL_LANES && take(in, none, more[0], 5).empty());
        CHECK((take(in, none, sent[0], 5) == Numbers{1, 2}));
        CHECK(out.waitingScripts() == 1 && out.waitingSync() == 1 && out.waiting() == 2);
        CHECK(more[0][3] & LANE_AFTER);
        out.onAck(1, 0, 5);  // all of it arrived: no need to say so any more
        CHECK(!(apart(out, {event(1, 3)})[0][3] & LANE_AFTER));
    }
}

static void datagramsFitAndACutOneIsNotTaken() {
    Outgoing out, none;
    Incoming in;
    out.split();
    in.lanes = true;
    in.sync.hold(3, 0, 0, event(1, 1));
    for (uint32_t i = 1; i <= 60; ++i) {
        Item it = node(static_cast<uint16_t>(i % 5), 6, i);
        it.data.assign(i * 3, 7);
        out.push(it);
    }
    const auto sent = flush(out, in, 1, 600);
    CHECK(sent.size() > 5);
    Incoming there;
    size_t got = 0;
    for (const Bytes& b : sent) {
        CHECK(b.size() <= 600);
        Incoming cut;
        for (size_t n = 3; n < b.size(); ++n) CHECK(take(cut, none, Bytes(b.begin(), b.begin() + n), 1).empty());
        got += take(there, none, b, 1).size();
    }
    CHECK(got == 60);
    // The very bytes the server's test reads (proto/src/lanes.rs, `the_bytes_are_those_of_the_client`).
    Outgoing one;
    one.split();
    one.push(blob(8, 1));
    one.push(event(0x0102, 0x03040506));
    Incoming acks;
    acks.sync.next = 6;
    acks.sync.early[8] = {};
    auto bytes = flush(one, acks, 1);
    CHECK((bytes.size() == 2 && bytes[0] == Bytes{'V', 'M', 28, 13, 5, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1,
                                                  0, 0, 255, 255, 4, 2, 1, 6, 5, 4, 3, 4, 0}));
    acks.sync.early.clear();
    Outgoing two;
    two.split();
    two.push(event(1, 1));
    two.push(blob(8, 1));
    bytes = flush(two, acks, 1);
    CHECK((bytes.size() == 2 && bytes[1] == Bytes{'V', 'M', 28, 20, 5, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1,
                                                  0, 0, 0, 0, 6, 8, 0, 4, 1, 0, 0, 0}));
}

// Everything arrives, once, and after what it follows, over a line that loses `loss` and changes the order.
static void overABadLine(double loss, unsigned seed) {
    std::mt19937 rng(seed);
    auto chance = [&](double p) { return std::uniform_real_distribution<>(0, 1)(rng) < p; };
    Outgoing out, back;
    Incoming in, backIn;
    out.setRto(true);
    std::multimap<uint64_t, std::pair<bool, Bytes>> flight;
    std::vector<Item> sent;
    std::map<uint32_t, size_t> place;
    auto post = [&](uint64_t now, bool there, const Bytes& b) {
        if (!chance(loss)) flight.insert({now + 30 + rng() % 40, {there, b}});
    };
    uint64_t now = 10;
    for (; (sent.size() < 800 || out.waiting()) && now < 120000; now += 10) {
        for (int k = 0; k < 3 && sent.size() < 800; ++k) {
            const uint32_t n = static_cast<uint32_t>(sent.size()) + 1;
            const uint16_t who = static_cast<uint16_t>(1 + rng() % 5);
            const unsigned what = rng() % 12;
            sent.push_back(what == 0 ? entity(who, n) : what == 1 ? blob(11, n) : what == 2 ? blob(18, n) : what < 5 ? blob(2, n) : what == 5 ? node(who, 4, n)
                           : what < 8 ? node(who, 7, n) : what < 10 ? node(who, 3, n) : event(who, n));
            out.push(sent.back());
        }
        if (now == 1000) {
            out.split();
            back.split();
            in.lanes = backIn.lanes = true;
        }
        for (const Bytes& b : flush(out, backIn, now)) post(now, true, b);
        while (!flight.empty() && flight.begin()->first <= now) {
            const auto [there, b] = flight.begin()->second;
            flight.erase(flight.begin());
            if (!there) take(backIn, out, b, now);
            else for (uint32_t n : take(in, back, b, now)) CHECK(place.emplace(n, place.size()).second);
        }
        if (in.ackDue()) post(now, false, in.ack().b);
    }
    CHECK(place.size() == sent.size() && out.waiting() == 0);
    if (place.size() != sent.size()) return;
    int wrong = 0;
    for (size_t j = 0; j < sent.size(); ++j)
        for (size_t i = 0; i < j; ++i) {
            const bool a = isScriptItem(sent[i]), b = isScriptItem(sent[j]);
            const uint32_t x = Order::chain(sent[i]), y = Order::chain(sent[j]);
            const bool follows = b || (!a && (x == Order::kWall || y == Order::kWall || x == y));
            if (follows && place[static_cast<uint32_t>(i) + 1] > place[static_cast<uint32_t>(j) + 1]) ++wrong;
        }
    CHECK(wrong == 0);
}

static void theRulesAreTheServers() {
    std::ifstream f("testdata/lanes.txt");
    CHECK(f.good());
    std::map<std::string, std::set<int>> rules;
    for (std::string line; std::getline(f, line);) {
        if (line.empty() || line[0] == '#') continue;
        std::istringstream in(line);
        std::string what, rule;
        in >> what >> rule;
        for (int n; in >> n;) rules[what + " " + rule].insert(n);
    }
    CHECK(rules.size() == 5);
    for (int n = 0; n < 256; ++n) {
        const uint8_t k = static_cast<uint8_t>(n);
        CHECK(isScriptBlob(k) == (rules["blob script"].count(n) > 0));
        CHECK((Order::chain(blob(k, 0)) == Order::kHits) == (rules["blob hits"].count(n) > 0));
        const uint32_t of = Order::chain(node(9, k, 0));
        CHECK((of == Order::kWall) == (rules["node all"].count(n) > 0));
        CHECK((of != Order::kWall && of != Order::chain(event(9, 0))) == (rules["node own"].count(n) > 0));
        Item e = event(9, 0);
        e.event = k;
        CHECK((Order::chain(e) == Order::kWall) == (rules["event all"].count(n) > 0));
    }
}

int main() {
    whatALossHoldsBack();
    datagramsFitAndACutOneIsNotTaken();
    for (unsigned seed = 1; seed <= 4; ++seed) overABadLine(seed % 2 ? 0.1 : 0.3, seed);
    theRulesAreTheServers();
    if (failed) printf("%d failed\n", failed);
    else printf("lanes_test: ok\n");
    return failed ? 1 : 0;
}
