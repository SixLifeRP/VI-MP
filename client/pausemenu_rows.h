// pausemenu_rows.h: VI:MP's entries in the game's pause menu (pausemenu.h), and what they do.
//
// In the main list, after Settings:
// - VI:MP: closes the pause menu and opens the launcher in the game, as F2 does (settings::openLauncher). The game has
//   no function we know that closes its menu, and offline no script runs while it is up: the Escape key is pressed for
//   the player, from a thread of its own, and the script thread opens the launcher once the menu is gone.
// - Disconnect (only on a server: leaves it and stays in the game) and Quit the game. Each opens a page with one entry
//   that does it, so a stray press does nothing; B or Escape goes back.
// The game rebuilds the pause menu each time it opens, so it shows what is true then.
//
// The game's interface thread posts the events (event() below).
// Included by vimp.cpp inside its anonymous namespace, after settings.h (it uses lobby::, settings::, logf).
#pragma once

namespace pausemenu_rows {

namespace pm = modsdk::pause_menu;

struct Built {
    size_t launcherPage = SIZE_MAX, leavePage = SIZE_MAX, quitPage = SIZE_MAX;  // SIZE_MAX: not there
};

std::mutex g_mu;
Built g_built;                        // what the last pages built hold (the game shows those)
std::atomic<bool> g_onServer{false};  // on a server now (frame()): the menu has Disconnect
std::atomic<uint32_t> g_language{0};  // GET_CURRENT_LANGUAGE as last read (readLanguage)
// The game's own icons, in its pausemenu_textures (each has its _focus).
constexpr const char* kLeaveIcon = "index_personal";
constexpr const char* kQuitIcon = "index_quit";
std::atomic<bool> g_leave{false};          // Disconnect was picked: the script thread leaves (takeLeave)
std::atomic<uint64_t> g_launcherAsked{0};  // VI:MP was picked then: the script thread opens the launcher (0: no)
constexpr uint64_t kMenuCloses = 1500;     // the launcher opens over the menu when it is still up after this

// On the thread that reads the layout: reads what the menu shows, changes nothing of the game.
std::vector<pm::Page> pages() {
    Built b;
    std::vector<pm::Page> all;
    const auto add = [&](const char* title, const char* entry, const char* icon, bool direct) {
        pm::Entry e;
        e.label = entry;
        all.push_back(pm::Page{title, {e}, true, icon, direct});
        return all.size() - 1;
    };
    const pausemenu_lang::Words& w = pausemenu_lang::wordsFor(pausemenu_lang::localeOf(g_language));
    b.launcherPage = add("VI:MP", "VI:MP", "", true);
    if (g_onServer) b.leavePage = add(w.disconnect, w.leaveYes, kLeaveIcon, false);
    b.quitPage = add(w.quit, lobby::g_on ? w.quitUnsaved : w.quitYes, kQuitIcon, false);
    std::lock_guard<std::mutex> lk(g_mu);
    g_built = b;
    return all;
}

// The pause menu closes on Escape from its main list, which is where the VI:MP entry is.
void closeMenu() {
    std::thread([] {
        Sleep(50);  // the press that picked the entry is over
        if (!gameInFront()) return;
        atKey(true, VK_ESCAPE);
        Sleep(60);
        atKey(false, VK_ESCAPE);
    }).detach();
}

// On the game's interface thread.
void event(const pm::Event& e) {
    if (e.kind != pm::Event::Kind::Select) return;
    Built b;
    {
        std::lock_guard<std::mutex> lk(g_mu);
        b = g_built;
    }
    if (e.page == b.launcherPage) {
        // The game sends a select for each press: a second Escape would open the menu again.
        const uint64_t t = GetTickCount64();
        uint64_t none = 0;
        if (!g_launcherAsked.compare_exchange_strong(none, t)) return;
        logf("pause menu: VI:MP picked");
        closeMenu();
    } else if (e.page == b.leavePage) {
        logf("pause menu: Disconnect picked");
        g_leave = true;
    } else if (e.page == b.quitPage) {
        logf("pause menu: Quit the game picked");
        closeGame("pause menu");  // here: offline no script runs under this menu
    }
}

// Once after Disconnect was picked, on the script thread.
bool takeLeave() { return g_leave.exchange(false); }

// On the script thread: the game's language, which can change in its settings.
void readLanguage() {
    const uint32_t l = gta::invoke<uint32_t>(0x397CA033246E825Aull);  // GET_CURRENT_LANGUAGE
    if (g_language.exchange(l) == l) return;
    const std::string_view locale = pausemenu_lang::localeOf(l);
    logf("pause menu: the game's language is %.*s (0x%08X): entries in %s", static_cast<int>(locale.size()),
         locale.data(), l, pausemenu_lang::wordsFor(locale).language);
}

// Every frame, on the script thread, before settings::frame (which opens the launcher asked for here). `up`: the pause
// menu is.
void frame(uint64_t now, bool up) {
    static uint64_t nextLanguage = 0;
    if (now >= nextLanguage) {
        nextLanguage = now + 1000;
        readLanguage();
    }
    g_onServer = !lobby::g_on && !g_lost.dropped && g_myId >= 0;
    const uint64_t asked = g_launcherAsked;
    if (!asked) return;
    if (up && GetTickCount64() - asked < kMenuCloses) return;
    if (up) logf("pause menu: still up after %llu ms: the launcher opens over it", static_cast<unsigned long long>(kMenuCloses));
    g_launcherAsked = 0;
    if (launcherpage::state() == launcherpage::State::Closed) lobby::g_wantMenu = true;
}

// Once, when the plugin starts.
void start() {
    readLanguage();
    pausemenu::Hooks h;
    h.pages = pages;
    h.event = event;
    pausemenu::start(reinterpret_cast<uintptr_t>(vimp::host::gameBase()),
                     ::vimp::gamehost::runtime_info().game_build_stamp(), [](const char* line) { logf("%s", line); },
                     std::move(h));
}

}  // namespace pausemenu_rows
