// CreateVehicle tickets belong to the requesting resource until that resource
// takes the result. Once handed out, the vehicle's lifetime is unchanged.
#pragma once

#include <cstddef>
#include <cstdint>
#include <map>
#include <string>
#include <vector>

namespace scriptvehiclejobs {

enum class Poll { Missing, Pending, Ready, OtherResource };

template <class Ref>
class Registry {
public:
    static constexpr std::size_t kMaxOutstanding = 64;  // asked for and not taken yet, not the cars that exist
    static constexpr std::size_t kMaxPerResource = 32;
    static constexpr uint64_t kReadyLifetimeMs = 30000;

    // Why `resource` may not ask for another one now; null: it may.
    const char* refused(const std::string& resource) const {
        if (jobs_.size() >= kMaxOutstanding) return "all resources together wait for as many as they may";
        std::size_t own = 0;
        for (const auto& [_, job] : jobs_)
            if (job.resource == resource && ++own == kMaxPerResource) return "it waits for as many as a resource may";
        return nullptr;
    }

    bool ask(int ticket, const std::string& resource) {
        if (ticket <= 0 || resource.empty() || refused(resource)) return false;
        return jobs_.emplace(ticket, Job{resource, false, 0, {}}).second;
    }

    bool wanted(int ticket) const { return jobs_.find(ticket) != jobs_.end(); }

    // False if the resource stopped while the game yielded. The caller still
    // owns the unclaimed exact ref and must clean it up.
    bool complete(int ticket, const Ref& ref, uint64_t now) {
        auto it = jobs_.find(ticket);
        if (it == jobs_.end() || it->second.ready) return false;
        it->second.ready = true;
        it->second.readyAt = now;
        it->second.ref = ref;
        return true;
    }

    void failed(int ticket) {
        auto it = jobs_.find(ticket);
        if (it != jobs_.end() && !it->second.ready) jobs_.erase(it);
    }

    Poll poll(int ticket, const std::string& resource, Ref& out, bool consume = true) {
        auto it = jobs_.find(ticket);
        if (it == jobs_.end()) return Poll::Missing;
        if (it->second.resource != resource) return Poll::OtherResource;
        if (!it->second.ready) return Poll::Pending;
        out = it->second.ref;
        if (consume) jobs_.erase(it);
        return Poll::Ready;
    }

    // Give a live VM time to take its result, but don't let an abandoned coroutine
    // keep the car and its capacity until the entire resource stops.
    std::vector<Ref> expireReady(uint64_t now) {
        std::vector<Ref> abandoned;
        for (auto it = jobs_.begin(); it != jobs_.end();) {
            const auto& job = it->second;
            if (!job.ready || now < job.readyAt || now - job.readyAt < kReadyLifetimeMs) { ++it; continue; }
            abandoned.push_back(job.ref);
            it = jobs_.erase(it);
        }
        return abandoned;
    }

    // Cancel pending tickets and give the caller only this resource's finished,
    // unclaimed vehicles to remove. A restarted VM gets fresh tickets.
    std::vector<Ref> stop(const std::string& resource) {
        std::vector<Ref> abandoned;
        for (auto it = jobs_.begin(); it != jobs_.end();) {
            if (it->second.resource != resource) { ++it; continue; }
            if (it->second.ready) abandoned.push_back(it->second.ref);
            it = jobs_.erase(it);
        }
        return abandoned;
    }

private:
    struct Job {
        std::string resource;
        bool ready;
        uint64_t readyAt;
        Ref ref;
    };
    std::map<int, Job> jobs_;
};

}  // namespace scriptvehiclejobs
