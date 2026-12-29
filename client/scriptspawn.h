// The queue of what resources ask the game to make (CreateVehicle, CreatePed, CreateObject). Creating is asynchronous in
// GTA VI: the game takes many requests at once and each is done some frames later. So nothing here waits: every pass
// moves all the jobs on, a model that is still loading holds up only its own job, and up to kAtOnce are being made at
// the same time. Plain C++ (scriptspawn_test.cpp runs it without the game); the natives are in vimp.cpp.
//
// Two passes a frame, around the scripts': finish() before them, so a thread waiting for its entity gets it in the frame
// the game made it, and begin() after them, so what they ask for goes to the game in that same frame.
#pragma once

#include <cstddef>
#include <cstdint>
#include <deque>

namespace scriptspawn {

constexpr std::size_t kAtOnce = 8;      // being made by the game at the same time
constexpr int kMaxFrames = 300;         // the game answers within this many, or the job counts as refused
constexpr uint64_t kAskAgainMs = 1000;  // a model still loading is asked for again this often

enum class Model { loading, in, none };              // none: no such model, or not of this kind
enum class Making { going, made, refused };
enum class End { made, noModel, modelLate, refused, slow };

inline const char* why(End e) {
    switch (e) {
    case End::made: return "made";
    case End::noModel: return "there is no such model of this kind";
    case End::modelLate: return "its model did not load in time";
    case End::refused: return "the game refused it";
    case End::slow: return "the game did not finish it in time";
    }
    return "?";
}

// Job: what vimp.cpp keeps of one; it has an `int ticket`. Ref: the game's entity reference.
// Game: what the queue asks of the game,
//   bool wanted(const Job&)                    whoever asked still wants it
//   Model model(const Job&, bool ask)          whether its model is in; `ask`: ask the game for it too
//   bool room(const Job&)                      the game has room for one more of these now
//   uint32_t begin(const Job&)                 asks the game to make it: a handle, or 0 (refused)
//   Making poll(uint32_t handle, Ref&)
//   void abandon(uint32_t handle)              nobody waits for it now: whatever comes of it is deleted
//   void ended(Job&, const Ref&, End, uint64_t modelMs, uint64_t makeMs)
template <class Job, class Ref>
class Queue {
public:
    explicit Queue(uint64_t modelWaitMs) : modelWaitMs_(modelWaitMs) {}

    void ask(const Job& job, uint64_t now) {
        Entry e;
        e.job = job;
        e.asked = now;
        jobs_.push_back(e);
    }
    std::size_t size() const { return jobs_.size(); }
    bool has(int ticket) const {
        for (const Entry& e : jobs_)
            if (e.job.ticket == ticket) return true;
        return false;
    }

    // Those whoever asked has given up: none of them ends.
    template <class Game, class Which>
    void drop(Game& game, Which which) {
        for (std::size_t i = 0; i < jobs_.size();) {
            if (!which(jobs_[i].job)) { ++i; continue; }
            if (jobs_[i].handle) game.abandon(jobs_[i].handle);
            jobs_.erase(jobs_.begin() + static_cast<std::ptrdiff_t>(i));
        }
    }

    // Before the scripts' pass: what the game has finished.
    template <class Game>
    void finish(Game& game, uint64_t now) {
        dropUnwanted(game);
        for (std::size_t i = 0; i < jobs_.size();) {
            Entry& e = jobs_[i];
            if (!e.handle) { ++i; continue; }
            Ref made{};
            const Making m = game.poll(e.handle, made);
            if (m == Making::going) {
                if (++e.frames < kMaxFrames) { ++i; continue; }
                game.abandon(e.handle);
            }
            end(game, i, made, m == Making::made ? End::made : m == Making::refused ? End::refused : End::slow, now);
        }
    }

    // After it: models asked for, and the next ones begun, in the order they were asked, except that one whose model is
    // not in yet, or that the game has no room for, lets the others past.
    template <class Game>
    void begin(Game& game, uint64_t now) {
        dropUnwanted(game);
        std::size_t making = 0;
        for (const Entry& e : jobs_) making += e.handle != 0;
        for (std::size_t i = 0; i < jobs_.size();) {
            Entry& e = jobs_[i];
            if (e.handle) { ++i; continue; }
            if (!e.in) {
                const bool ask = !e.modelAsked || now - e.modelAsked >= kAskAgainMs;
                const Model m = game.model(e.job, ask);
                if (ask) e.modelAsked = now ? now : 1;
                if (m == Model::none) { end(game, i, Ref{}, End::noModel, now); continue; }
                if (m == Model::loading) {
                    if (now - e.asked >= modelWaitMs_) end(game, i, Ref{}, End::modelLate, now);
                    else ++i;
                    continue;
                }
                e.in = true;
                e.loaded = now;
            }
            if (making >= kAtOnce || !game.room(e.job)) { ++i; continue; }
            e.began = now;
            e.handle = game.begin(e.job);
            if (!e.handle) { end(game, i, Ref{}, End::refused, now); continue; }
            ++making;
            ++i;
        }
    }

private:
    struct Entry {
        Job job{};
        uint64_t asked = 0, modelAsked = 0, loaded = 0, began = 0;
        bool in = false;      // its model
        uint32_t handle = 0;  // being made
        int frames = 0;
    };

    template <class Game>
    void dropUnwanted(Game& game) {
        drop(game, [&](const Job& job) { return !game.wanted(job); });
    }
    // Off the queue first: `ended` may ask for another one.
    template <class Game>
    void end(Game& game, std::size_t i, const Ref& ref, End how, uint64_t now) {
        Entry e = jobs_[i];
        jobs_.erase(jobs_.begin() + static_cast<std::ptrdiff_t>(i));
        game.ended(e.job, ref, how, (e.in ? e.loaded : now) - e.asked, e.began ? now - e.began : 0);
    }

    std::deque<Entry> jobs_;
    uint64_t modelWaitMs_;
};

}  // namespace scriptspawn
