// uipages.h: the pages VI:MP's own interface is drawn with (Chromium, nui.h): what they are called, what they are told
// and when. ui.h fills them; docs/UI.md ("A page of your own") is this protocol for people who write one.
//
// Three pages: the HUD (notices, connection badge, connection-lost box), the chat and the player list. The HUD is ours
// (hud.html) and no server replaces it. The chat and the list are the pages of the server's `chat` and `playerlist`
// resources, which ask for it with SetVimpInterfacePage; for a server whose resources are older than that, the client has
// a copy of the same pages built in (server-data/resources/*/html).
//
// A page counts once it said `vimp-ready`, and says it again whenever it is loaded again (Chromium restarted, a resource
// restarted): then it is told everything from the start. Until then, and while Chromium cannot show pages, ui_kit.h draws
// that part as it always did, so the player never goes without a chat or without knowing that the connection dropped.
//
// A page is only told what changed. A chat nobody writes in gets no message, so it draws no picture.
//
// No game and no Windows here: uipages_test.cpp runs it.
#pragma once
#include <cstdint>
#include <cstdio>
#include <map>
#include <set>
#include <string>
#include <string_view>

#include "joincard.h"
#include "script_guard.h"

namespace uipages {

enum Part { kHud, kChat, kPlayers, kParts };

inline const char* ownPage(int part) { return part >= 0 && part < kParts ? script_guard::kInterfacePages[part].data() : ""; }

// The part a script names in SetVimpInterfacePage, or -1. The HUD is not on offer: a player always sees that the
// connection dropped.
inline int partOf(std::string_view name) {
    if (name == "chat") return kChat;
    if (name == "playerlist") return kPlayers;
    return -1;
}

constexpr uint64_t kOwnerMs = 10000;  // a resource's page that says nothing for this long: ours shows until it does
constexpr uint64_t kLostAckMs = 700;  // the connection-lost box: drawn by us when the page has not said it shows it

// ---- one JSON object, field by field -------------------------------------------------------------------------------
class Object {
public:
    explicit Object(const char* type = nullptr) {
        if (type) text("type", type);
    }
    Object& raw(const char* key, const std::string& json) {
        s_ += s_.size() > 1 ? ",\"" : "\"";
        s_ += key;
        s_ += "\":";
        s_ += json;
        return *this;
    }
    Object& text(const char* key, const std::string& v) { return raw(key, joincard::jsonString(v)); }
    Object& flag(const char* key, bool v) { return raw(key, v ? "true" : "false"); }
    Object& whole(const char* key, int64_t v) { return raw(key, std::to_string(v)); }
    Object& number(const char* key, double v, int decimals = 2) {
        char b[48];
        std::snprintf(b, sizeof b, "%.*f", decimals, v == v && v < 1e9 && v > -1e9 ? v : 0.0);
        return raw(key, b);
    }
    Object& colour(const char* key, uint32_t rgb) {
        char b[16];
        std::snprintf(b, sizeof b, "\"#%06x\"", rgb & 0xFFFFFFu);
        return raw(key, b);
    }
    std::string str() const { return s_ + "}"; }

private:
    std::string s_ = "{";
};

class Array {
public:
    void add(const std::string& json) {
        if (s_.size() > 1) s_ += ',';
        s_ += json;
    }
    bool empty() const { return s_.size() == 1; }
    std::string str() const { return s_ + "]"; }

private:
    std::string s_ = "[";
};

// ---- which page draws each part ------------------------------------------------------------------------------------
class Pages {
public:
    // A resource's script asked for a part. The last one to ask has it.
    void claim(int part, const std::string& res, uint64_t now) {
        if (part != kChat && part != kPlayers) return;
        P& p = p_[part];
        p.owner = res;
        p.ownerReady = loaded_.count(res) != 0;  // it may ask long after its page was there
        p.askedAt = now;
        p.told.clear();
        ++p.round;
    }
    // A resource stopped: what it had is ours again.
    void drop(const std::string& res) {
        loaded_.erase(res);
        for (P& p : p_)
            if (p.owner == res) {
                p.owner.clear();
                p.ownerReady = false;
                p.told.clear();
                ++p.round;
            }
    }
    // A page went away (not the resource): it has to say it is ready again.
    void gone(const std::string& page) {
        loaded_.erase(page);
        for (int i = 0; i < kParts; ++i) {
            if (page == ownPage(i)) p_[i].ownReady = false, forget(i, false);
            if (page == p_[i].owner) p_[i].ownerReady = false, forget(i, true);
        }
    }
    // `page` said it is loaded. False: it draws none of these (yet: its script may still ask).
    bool ready(const std::string& page) {
        loaded_.insert(page);
        bool ours = false;
        for (int i = 0; i < kParts; ++i) {
            const bool owner = !p_[i].owner.empty() && page == p_[i].owner;
            if (!owner && page != ownPage(i)) continue;
            ours = true;
            (owner ? p_[i].ownerReady : p_[i].ownReady) = true;
            forget(i, owner);
        }
        return ours;
    }
    // Whether `page` is the one that draws the part now.
    bool draws(int part, const std::string& page) const { return !page.empty() && page == drawer(part); }
    // Whether `page` is to do with the part: it draws it, or will.
    bool has(int part, const std::string& page) const { return page == p_[part].owner || page == ownPage(part); }
    // The page that draws it; empty: none does yet.
    std::string drawer(int part) const {
        const P& p = p_[part];
        if (!p.owner.empty() && p.ownerReady) return p.owner;
        return p.ownReady ? ownPage(part) : "";
    }
    // Whether our own page is to be open: not while a resource's draws the part, nor while one may still come.
    bool wantsOwn(int part, bool resourcesStarted, uint64_t now) const {
        const P& p = p_[part];
        if (part == kHud) return true;
        if (p.owner.empty()) return resourcesStarted;
        return !p.ownerReady && now - p.askedAt > kOwnerMs;
    }
    // Whether this message is news to the page that draws `part`: `slot` names what it is about, and the same words about
    // the same thing are said once.
    bool news(int part, const std::string& slot, const std::string& json) {
        std::string& last = p_[part].told[slot];
        if (last == json) return false;
        last = json;
        return true;
    }
    // Counts the times the page that draws `part` started from nothing: what is sent as it happens (chat lines, notices)
    // is then sent again.
    uint32_t round(int part) const { return p_[part].round; }

private:
    struct P {
        std::string owner;
        bool ownerReady = false, ownReady = false;
        uint64_t askedAt = 0;
        uint32_t round = 1;
        std::map<std::string, std::string> told;
    };
    // `owner`: whose state changed; our own page behind a resource's does not reset what the resource's was told.
    void forget(int part, bool owner) {
        P& p = p_[part];
        if (!owner && !p.owner.empty() && p.ownerReady) return;
        p.told.clear();
        ++p.round;
    }
    P p_[kParts];
    std::set<std::string> loaded_;  // every page that said it is ready
};

}  // namespace uipages
