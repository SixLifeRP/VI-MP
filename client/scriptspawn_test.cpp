// scriptspawn_test: how what resources create goes through the game, several at once (scriptspawn.h), no game.
#include "scriptspawn.h"

#include <cstdio>
#include <map>
#include <set>
#include <string>
#include <vector>

using namespace scriptspawn;

static int g_checks = 0, g_failed = 0;
static void check(bool ok, const char* what) {
    ++g_checks;
    if (!ok) {
        ++g_failed;
        std::printf("FAIL: %s\n", what);
    }
}

struct Job {
    int ticket = 0;
    uint64_t model = 0;
};

// A game where a model loads when the test says so and a creation takes `takes` polls.
struct Game {
    std::set<uint64_t> in, none;
    std::map<uint64_t, int> asked;
    std::set<int> unwanted;
    std::map<uint32_t, int> polls;
    std::map<uint32_t, int> ticketOf;
    std::vector<int> begun;
    std::vector<uint32_t> abandoned;
    struct Ended { int ticket; int ref; End how; uint64_t modelMs, makeMs; };
    std::vector<Ended> ended;
    int takes = 1;
    bool full = false, refuse = false, never = false;
    uint32_t next = 0;

    bool wanted(const Job& j) const { return !unwanted.count(j.ticket); }
    Model model(const Job& j, bool ask) {
        if (none.count(j.model)) return Model::none;
        if (in.count(j.model)) return Model::in;
        if (ask) ++asked[j.model];
        return Model::loading;
    }
    bool room(const Job&) const { return !full; }
    uint32_t begin(const Job& j) {
        if (refuse) return 0;
        begun.push_back(j.ticket);
        ticketOf[++next] = j.ticket;
        return next;
    }
    Making poll(uint32_t h, int& ref) {
        if (never || ++polls[h] < takes) return Making::going;
        ref = 100 + ticketOf[h];
        return Making::made;
    }
    void abandon(uint32_t h) { abandoned.push_back(h); }
    void ended_(int t, int r, End e, uint64_t a, uint64_t b) { ended.push_back({t, r, e, a, b}); }
};
// `ended` is both the record and the call: the call goes through this.
struct Hooks : Game {
    void ended(Job& j, const int& ref, End how, uint64_t modelMs, uint64_t makeMs) { ended_(j.ticket, ref, how, modelMs, makeMs); }
    std::vector<Game::Ended>& log() { return Game::ended; }
};
using Jobs = Queue<Job, int>;

int main() {
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        q.ask({1, 7}, 1000);
        check(q.has(1) && q.size() == 1, "asked: in the queue");
        q.begin(g, 1000);
        check(g.begun == std::vector<int>{1} && g.asked.empty(), "a model already in: begun in the same pass, not asked for");
        q.finish(g, 1033);
        check(g.log().size() == 1 && g.log()[0].ref == 101 && g.log()[0].how == End::made, "made by the next frame");
        check(g.log()[0].modelMs == 0 && g.log()[0].makeMs == 33 && !q.has(1), "and off the queue, with its times");
    }
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        q.ask({1, 5}, 1000);  // a model that is not in
        q.ask({2, 7}, 1000);
        q.begin(g, 1000);
        check(g.begun == std::vector<int>{2}, "a model still loading does not hold up the others");
        check(g.asked[5] == 1, "it is asked for");
        q.finish(g, 1033);
        for (uint64_t t = 1033; t < 1990; t += 33) q.begin(g, t);
        check(g.asked[5] == 1, "not again every frame");
        q.begin(g, 2000);
        check(g.asked[5] == 2, "again after a second");
        g.in.insert(5);
        q.begin(g, 2033);
        q.finish(g, 2066);
        check(g.log().size() == 2 && g.log()[1].ticket == 1 && g.log()[1].modelMs == 1033 && g.log()[1].makeMs == 33, "made once it is in");
    }
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        g.takes = 6;  // about 200 ms at 30 frames a second
        for (int t = 1; t <= 10; ++t) q.ask({t, 7}, 0);
        q.begin(g, 0);
        check(g.begun.size() == kAtOnce && g.begun[0] == 1, "several are made at once, up to the limit");
        int frames = 0;
        while (q.size() && frames < 100) {
            ++frames;
            q.finish(g, static_cast<uint64_t>(frames) * 33);
            q.begin(g, static_cast<uint64_t>(frames) * 33);
        }
        check(frames == 12 && g.log().size() == 10, "ten in the time of two, not of ten");
        std::set<int> seen;
        for (const auto& e : g.log()) seen.insert(e.ticket);
        check(seen.size() == 10, "each one once");
    }
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        g.none = {9};
        q.ask({1, 9}, 0);
        q.begin(g, 0);
        check(g.log().size() == 1 && g.log()[0].how == End::noModel, "no such model: refused at once");
        g.refuse = true;
        q.ask({2, 7}, 0);
        q.begin(g, 0);
        check(g.log().size() == 2 && g.log()[1].how == End::refused && !q.size(), "refused by the game");
        g.refuse = false;
        q.ask({3, 5}, 1000);
        q.begin(g, 1000);
        q.begin(g, 60999);
        check(q.has(3), "a model gets its time");
        q.begin(g, 61000);
        check(!q.has(3) && g.log().back().how == End::modelLate && g.log().back().modelMs == 60000, "and no more");
        g.full = true;
        q.ask({4, 7}, 0);
        q.begin(g, 0);
        check(q.has(4) && g.begun.empty(), "no room in the game: it waits");
        g.full = false;
        q.begin(g, 33);
        check(g.begun == std::vector<int>{4}, "and goes when there is");
    }
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        g.never = true;
        q.ask({1, 7}, 0);
        q.begin(g, 0);
        for (int i = 1; i < kMaxFrames; ++i) q.finish(g, static_cast<uint64_t>(i));
        check(q.has(1) && g.abandoned.empty(), "the game may take its time");
        q.finish(g, 9999);
        check(!q.has(1) && g.log().size() == 1 && g.log()[0].how == End::slow, "too long: refused");
        check(g.abandoned.size() == 1, "and handed over, so a late one is deleted");
    }
    {
        Hooks g;
        Jobs q(60000);
        g.in = {7};
        g.takes = 5;
        q.ask({1, 7}, 0);
        q.ask({2, 5}, 0);
        q.ask({3, 7}, 0);
        q.begin(g, 0);
        g.unwanted = {1, 2};
        q.finish(g, 33);
        check(!q.has(1) && !q.has(2) && q.has(3), "their resource stopped: gone from the queue");
        check(g.abandoned.size() == 1 && g.ticketOf[g.abandoned[0]] == 1, "only the one being made is handed over");
        check(g.log().empty(), "and nobody is told");
    }
    std::printf("scriptspawn_test: %d checks, %d failed\n", g_checks, g_failed);
    return g_failed ? 1 : 0;
}
