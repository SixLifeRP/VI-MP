// What the server sends, read the moment it comes. No game calls, so netreceive_test.exe can check it without the game.
//
// The pass that runs inside the game used to read the socket itself, once a frame: at 30 frames a second a datagram
// waited up to 33 ms there, and that wait counted as time on the network. The shared clock (PING/PONG) came out late by
// part of it, so every car that is aimed at the present was aimed beside it, and each sender's lateness (jitter.h) held it.
//
// So a thread of its own waits on the socket, notes when each datagram came and queues it. Nothing else happens there:
// the pass still reads them all, in order, where it always did, and only it calls the game.
//
// Include after winsock2.h, or posix_net.h in the tests.
#pragma once
#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <mutex>
#include <thread>
#include <vector>
#ifndef _WIN32
#include <sys/select.h>
#endif

namespace netreceive {

constexpr size_t kMaxDatagram = 1500;
// So much waits here at most, while the game stands still (loading, a stall). The rest stays with Windows, which drops
// what it has no room for, as it always did.
constexpr size_t kMaxWaiting = 256 * 1024;

struct Datagram {
    const uint8_t* data;
    size_t size;
    uint64_t came;  // our clock
};

// One thread puts in, one takes out.
class Inbox {
public:
    void put(const uint8_t* data, size_t size, uint64_t came) {
        std::lock_guard<std::mutex> l(mu_);
        in_.items.push_back({in_.bytes.size(), size, came});
        in_.bytes.insert(in_.bytes.end(), data, data + size);
    }
    bool full() {
        std::lock_guard<std::mutex> l(mu_);
        return in_.bytes.size() + kMaxDatagram > kMaxWaiting;
    }
    // The oldest one not taken yet; its bytes are there until the next call.
    bool take(Datagram& d) {
        if (at_ == out_.items.size()) {
            out_.bytes.clear();  // both keep their memory: nothing is allocated once they are as large as they get
            out_.items.clear();
            at_ = 0;
            std::lock_guard<std::mutex> l(mu_);
            std::swap(in_, out_);
        }
        if (at_ == out_.items.size()) return false;
        const Item& i = out_.items[at_++];
        d = {out_.bytes.data() + i.at, i.size, i.came};
        return true;
    }

private:
    struct Item {
        size_t at, size;
        uint64_t came;
    };
    struct Batch {
        std::vector<uint8_t> bytes;
        std::vector<Item> items;
    };
    std::mutex mu_;
    Batch in_;       // under mu_
    Batch out_;      // the taker's
    size_t at_ = 0;  // the taker's: the next of out_
};

// Reads `sock` (which does not block) into `inbox` until `alive` is false. `now`: our clock, in ms.
inline void run(SOCKET sock, const std::atomic<bool>& alive, Inbox& inbox, uint64_t (*now)()) {
    const auto rest = [](int ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); };
    uint8_t buf[kMaxDatagram];
    while (alive) {
        if (inbox.full()) {
            rest(5);
            continue;
        }
        fd_set readable;
        FD_ZERO(&readable);
        FD_SET(sock, &readable);
        timeval most{0, 100 * 1000};  // to see `alive`
        const int ready = select(static_cast<int>(sock) + 1, &readable, nullptr, nullptr, &most);
        if (ready == 0) continue;
        int got = 0;
        while (ready > 0 && !inbox.full()) {
            const auto n = recv(sock, reinterpret_cast<char*>(buf), sizeof buf, 0);
            if (n < 0) break;  // no more, or one too long, which is gone
            inbox.put(buf, static_cast<size_t>(n), now());
            ++got;
        }
        if (!got) rest(1);  // an error that stays must not spin
    }
}

}  // namespace netreceive
