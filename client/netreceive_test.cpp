// netreceive_test: the thread that reads the socket (netreceive.h), over a real socket on this PC and without the game:
// everything comes once, in order and with the time it came, whatever the game's frame rate, and the clock it gives.
//   g++ -std=c++17 -o netreceive_test client/netreceive_test.cpp && ./netreceive_test
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#pragma comment(lib, "ws2_32.lib")
#else
#include "posix_net.h"
#endif

#include <cstdio>
#include <cstring>

#include "netreceive.h"
#include "wire.h"

static int failed = 0;
#define CHECK(c) \
    do { \
        if (!(c)) { \
            ++failed; \
            printf("FAIL line %d: %s\n", __LINE__, #c); \
        } \
    } while (0)

static uint64_t nowMs() {
    return static_cast<uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now().time_since_epoch()).count());
}

// Two sockets on this PC: what `from` sends comes in at `to`.
struct Pair {
    SOCKET from = INVALID_SOCKET, to = INVALID_SOCKET;
    sockaddr_in at{};
    Pair() {
        from = socket(AF_INET, SOCK_DGRAM, 0);
        to = socket(AF_INET, SOCK_DGRAM, 0);
        at.sin_family = AF_INET;
        at.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        socklen_t len = sizeof at;
        CHECK(bind(to, reinterpret_cast<sockaddr*>(&at), sizeof at) == 0);
        CHECK(getsockname(to, reinterpret_cast<sockaddr*>(&at), &len) == 0);
#ifdef _WIN32
        u_long nb = 1;
        ioctlsocket(to, FIONBIO, &nb);
#else
        fcntl(to, F_SETFL, O_NONBLOCK);
#endif
    }
    ~Pair() {
#ifdef _WIN32
        closesocket(from);
        closesocket(to);
#else
        close(from);
        close(to);
#endif
    }
    void send(const void* b, size_t n) {
        sendto(from, reinterpret_cast<const char*>(b), static_cast<int>(n), 0, reinterpret_cast<const sockaddr*>(&at), sizeof at);
    }
};

struct Reader {
    std::atomic<bool> alive{true};
    netreceive::Inbox inbox;
    std::thread thread;
    explicit Reader(SOCKET s) : thread([this, s] { netreceive::run(s, alive, inbox, nowMs); }) {}
    ~Reader() {
        alive = false;
        thread.join();
    }
};

static void theQueueKeepsOrderBytesAndTimes() {
    netreceive::Inbox in;
    netreceive::Datagram d{};
    CHECK(!in.take(d) && !in.full());
    const uint8_t b[] = {1, 2, 3, 4, 5};
    in.put(b, 3, 10);
    in.put(b, 0, 11);  // an empty one is one too
    CHECK(in.take(d) && d.size == 3 && d.came == 10 && std::memcmp(d.data, b, 3) == 0);
    in.put(b + 3, 2, 12);  // comes while the first ones are being read
    CHECK(in.take(d) && d.size == 0 && d.came == 11);
    CHECK(in.take(d) && d.size == 2 && d.came == 12 && d.data[0] == 4);
    CHECK(!in.take(d));
    std::vector<uint8_t> big(netreceive::kMaxDatagram);
    int n = 0;
    for (; !in.full() && n < 10000; ++n) in.put(big.data(), big.size(), 1);
    CHECK(static_cast<size_t>(n) == netreceive::kMaxWaiting / netreceive::kMaxDatagram);
    CHECK(in.take(d) && !in.full());
}

// 30 frames a second; the server sends every 7 ms. The times are those they came at, not those of the frames.
static void aSlowGameKnowsWhenEachCame() {
    Pair net;
    Reader reader(net.to);
    std::thread server([&] {
        for (uint32_t i = 0; i < 120; ++i) {
            const uint64_t sent[2] = {i, nowMs()};
            net.send(sent, sizeof sent);
            std::this_thread::sleep_for(std::chrono::milliseconds(7));
        }
    });
    uint64_t next = 0, waited = 0;
    int late = 0, bad = 0;
    for (int frame = 0; frame < 150 && next < 120; ++frame) {
        std::this_thread::sleep_for(std::chrono::milliseconds(33));
        const uint64_t now = nowMs();
        netreceive::Datagram d{};
        while (reader.inbox.take(d)) {
            uint64_t sent[2] = {};
            if (d.size == sizeof sent) std::memcpy(sent, d.data, sizeof sent);
            if (sent[0] != next++ || d.came < sent[1]) ++bad;
            if (d.came > sent[1] + 5) ++late;
            waited += now - d.came;
        }
    }
    server.join();
    CHECK(next == 120 && bad == 0);
    CHECK(late <= 12);           // this PC may be busy
    CHECK(waited / 120 >= 8);    // what reading them at the frame took for the network's
}

// The clock from pings answered at once, as the frame reads them and as they came: the first is off by part of a frame.
static void theClockIsRight() {
    Pair net;
    Reader reader(net.to);
    const int64_t ahead = 5000;  // the server's clock less ours
    wire::ClockSync byFrame, byArrival;
    std::atomic<bool> over{false};
    std::thread pings([&] {
        for (int i = 0; i < 24 && !over; ++i) {
            const uint64_t at = nowMs();
            const uint64_t pong[2] = {at, at + static_cast<uint64_t>(ahead)};
            net.send(pong, sizeof pong);
            std::this_thread::sleep_for(std::chrono::milliseconds(47));
        }
    });
    int got = 0;
    int64_t worstFrame = 0, worstArrival = 0;
    for (int frame = 0; frame < 60 && got < 24; ++frame) {
        std::this_thread::sleep_for(std::chrono::milliseconds(33));
        const uint64_t now = nowMs();
        netreceive::Datagram d{};
        while (reader.inbox.take(d)) {
            uint64_t pong[2] = {};
            if (d.size == sizeof pong) std::memcpy(pong, d.data, sizeof pong);
            byFrame.onPong(pong[0], pong[1], now);
            byArrival.onPong(pong[0], pong[1], d.came);
            if (++got <= 8) continue;
            worstFrame = std::max<int64_t>(worstFrame, std::abs(byFrame.offset - ahead));
            worstArrival = std::max<int64_t>(worstArrival, std::abs(byArrival.offset - ahead));
        }
    }
    over = true;
    pings.join();
    CHECK(got == 24);
    CHECK(worstArrival <= 2 && worstArrival <= worstFrame);
    printf("clock off by at most %lld ms read at the frame, %lld ms as it came\n", static_cast<long long>(worstFrame),
           static_cast<long long>(worstArrival));
}

// The game stands still and more comes than there is room for: the thread stops there, and goes on after.
static void aGameThatStandsStill() {
    Pair net;
    Reader reader(net.to);
    std::vector<uint8_t> big(1200);
    for (int i = 0; i < 600; ++i) {
        net.send(big.data(), big.size());
        if (i % 20 == 19) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
    size_t bytes = 0;
    netreceive::Datagram d{};
    while (reader.inbox.take(d)) {
        CHECK(d.size == big.size());
        bytes += d.size;
        if (bytes > 4 * netreceive::kMaxWaiting) break;
    }
    CHECK(bytes > netreceive::kMaxWaiting / 2);
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
    while (reader.inbox.take(d)) {}
    const char last[] = "still here";
    net.send(last, sizeof last);
    std::this_thread::sleep_for(std::chrono::milliseconds(150));
    CHECK(reader.inbox.take(d) && d.size == sizeof last);
}

int main() {
#ifdef _WIN32
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return 1;
#endif
    theQueueKeepsOrderBytesAndTimes();
    aSlowGameKnowsWhenEachCame();
    theClockIsRight();
    aGameThatStandsStill();
    if (failed) printf("%d failed\n", failed);
    else printf("netreceive_test: ok\n");
    return failed ? 1 : 0;
}
