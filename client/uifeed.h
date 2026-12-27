// uifeed.h: keeps the pages that draw VI:MP's interface (uipages.h) up to date, once a frame: opens them, tells them
// what changed and gives the chat's page the keyboard while the player writes. Whatever no page draws, ui_kit.h does.
//
// Included by ui.h inside its namespace, after the chat and before draw().
#pragma once

uipages::Pages g_pages;
bool g_ownOpen[uipages::kParts] = {};
std::string g_typingPage;          // the page the player is writing in ("" none: the native entry line)
std::string g_fed[uipages::kParts]; // each part's page of the last frame, for the log
uint32_t g_linesRound = 0, g_noticesRound = 0;  // Pages::round when the lines and the notices were last sent
uint64_t g_linesSent = 0, g_noticesSent = 0, g_clearsSent = 0;  // ChatLine::seq, Notice::seq, kit::g_chatCleared
uint64_t g_lostWaiting = 0;        // since when the page owes us "vimp-lost-shown" (0: it does not)

bool pagesWork() { return nui::usable() && nui::ingame(); }

// Whether a page draws the part in this frame.
bool pageDraws(int part) { return pagesWork() && !g_pages.drawer(part).empty(); }

void tell(int part, const char* slot, const std::string& json) {
    if (g_pages.news(part, slot, json)) nui::message(g_pages.drawer(part), json);
}

std::map<std::string, std::string> ownPageFiles(int part) {
    std::map<std::string, std::string> files;
    auto font = [&](const char* face, kit::Font f) { files[std::string("fonts/BarlowCondensed-") + face + ".ttf"] = kit::fontFile(f); };
    font("SemiBold", kit::SEMI);
    font("Bold", kit::BOLD);
    if (part != uipages::kPlayers) font("ExtraBold", kit::XBOLD);
    if (part != uipages::kChat) font("BlackItalic", kit::BLACK_IT);
    if (part == uipages::kHud) {
        files["index.html"] = kHudHtml;
    } else if (part == uipages::kChat) {
        files["index.html"] = kChatPageHtml;
        files["style.css"] = kChatPageCss;
        files["app.js"] = kChatPageJs;
    } else {
        files["index.html"] = kPlayersPageHtml;
        files["style.css"] = kPlayersPageCss;
        files["app.js"] = kPlayersPageJs;
    }
    return files;
}

// Our own pages: open while they are needed, gone when a resource's page draws the part or the server has it off.
void ownPages(uint64_t now) {
    const bool in = g_myId >= 0;
    for (int part = 0; part < uipages::kParts; ++part) {
        const std::string page = uipages::ownPage(part);
        if (g_ownOpen[part] && !nui::hasPage(page)) {  // the connection ended, and every page with it
            g_ownOpen[part] = false;
            g_pages.gone(page);
        }
        const bool off = (part == uipages::kChat && g_srvUi.part[serverui::kChat]) ||
                         (part == uipages::kPlayers && g_srvUi.part[serverui::kPlayers]);
        const bool want = in && !off && nui::usable() && g_pages.wantsOwn(part, g_joinScreenDone, now);
        if (want && !g_ownOpen[part]) {
            nui::page(page, "index.html", ownPageFiles(part));
            g_ownOpen[part] = nui::hasPage(page);
        } else if (!want && g_ownOpen[part] && in) {
            nui::drop(page);
            g_ownOpen[part] = false;
            g_pages.gone(page);
        }
    }
}

std::string lookJson(bool lift) {
    uipages::Object colours;
    colours.colour("night0", kit::kNight0).colour("night2", kit::kNight2).colour("flamingo", kit::kFlamingo)
        .colour("sunset", kit::kSunset).colour("aqua", kit::kAqua).colour("sun", kit::kSun).colour("sand", kit::kSand)
        .colour("mist", kit::kMist).colour("mist2", kit::kMist2).colour("ok", kit::kOk).colour("warn", kit::kWarn)
        .colour("danger", kit::kDanger);
    uipages::Object look("vimp:look");
    look.raw("colors", colours.str()).number("scale", s.scale);
    if (lift) look.whole("lift", g_liftGoal);
    return look.str();
}

std::string lineJson(const kit::ChatLine& l, uint64_t now) {
    static const char* const kinds[] = {"player", "system", "note", "me"};  // kit::ChatKind
    uipages::Object o;
    o.text("kind", kinds[std::clamp<int>(l.kind, 0, 3)]).text("name", l.name)
        .text("text", l.kind == kit::CHAT_ME ? chatcmd::meAction(l.body) : l.body)
        .colour("color", l.colour).whole("age", static_cast<int64_t>(now - std::min(now, l.born))).text("stamp", l.stamp);
    return o.str();
}

void feedLines(uint64_t now) {
    const uint32_t round = g_pages.round(uipages::kChat);
    const bool all = round != g_linesRound || g_clearsSent != kit::g_chatCleared;
    if (!all && g_linesSent == kit::g_chatSeq) return;
    uipages::Array lines;
    for (const kit::ChatLine& l : kit::g_chat)
        if (all || l.seq > g_linesSent) lines.add(lineJson(l, now));
    g_linesRound = round;
    g_linesSent = kit::g_chatSeq;
    g_clearsSent = kit::g_chatCleared;
    uipages::Object m("vimp:chat:lines");
    if (all) m.flag("clear", true);
    nui::message(g_pages.drawer(uipages::kChat), m.raw("lines", lines.str()).str());
}

void feedCommands(uint64_t now) {
    static uint64_t next = 0;
    static uint32_t round = 0;
    if (now < next && round == g_pages.round(uipages::kChat)) return;
    next = now + 1000;
    round = g_pages.round(uipages::kChat);
    uipages::Array all;
    for (const chatcmd::Match& m : chatcmd::matches("", serverChat(), false))
        all.add(uipages::Object().text("name", m.name).text("args", m.args).text("what", m.what).flag("server", m.server).str());
    tell(uipages::kChat, "commands", uipages::Object("vimp:chat:commands").raw("commands", all.str()).str());
}

// The page the player wrote in is done: the game gets the keyboard back once `key` is up (g_chatClosingKey).
void doneTyping(DWORD key) {
    nui::returnKeyboard(g_typingPage);
    g_typingPage.clear();
    if (g_typing && key) g_chatClosingKey = key;
    g_typing = false;
}

// onKey opens the chat, and takes what is written until the page has the keyboard: from then on the page does.
void feedTyping() {
    const std::string page = pageDraws(uipages::kChat) ? g_pages.drawer(uipages::kChat) : std::string();
    if (!g_typingPage.empty() && (!g_typing || page != g_typingPage || !nui::hasKeyboard(g_typingPage))) {
        nui::message(g_typingPage, uipages::Object("vimp:chat:close").str());
        doneTyping(0);
        return;
    }
    if (!g_typing || page.empty() || !g_typingPage.empty() || !nui::borrowKeyboard(page)) return;
    std::lock_guard<std::mutex> lk(g_editMu);
    nui::message(page, uipages::Object("vimp:chat:open").text("text", g_line.text).str());
    g_line.clear();
    g_typingPage = page;
}

void feedChat(uint64_t now) {
    tell(uipages::kChat, "look", lookJson(true));
    tell(uipages::kChat, "chat", uipages::Object("vimp:chat").flag("show", chatOn() && !g_pauseHud).whole("lines", g_chatLines)
        .whole("linesTyping", g_chatLinesTyping).whole("max", kMaxChatChars).str());
    if (!chatOn()) return;
    feedCommands(now);
    feedLines(now);
}

void feedPlayers(const std::vector<kit::RowView>& rows, size_t more, const std::string& summary, const std::string& key) {
    uipages::Array all;
    for (const kit::RowView& r : rows) {
        uipages::Object o;
        o.text("name", r.name).text("state", r.state).colour("color", r.colour)
            .colour("word", r.colour == kit::kOk || r.colour == kit::kSun ? kit::kMist : r.colour)
            .flag("me", r.me).flag("down", r.down).flag("away", r.away).flag("talking", r.talking)
            .number("health", r.health).colour("bar", kit::healthColour(r.health)).whole("dist", std::lround(r.dist));
        all.add(o.str());
    }
    tell(uipages::kPlayers, "players", uipages::Object("vimp:players").flag("show", true).text("title", "PLAYERS")
        .text("summary", summary).text("key", key).whole("more", static_cast<int64_t>(more)).raw("rows", all.str()).str());
}

void hidePlayers() { tell(uipages::kPlayers, "players", uipages::Object("vimp:players").flag("show", false).str()); }

void feedNotices(uint64_t now) {
    tell(uipages::kHud, "show", uipages::Object("vimp:show").flag("notices", !g_pauseHud).str());
    const uint32_t round = g_pages.round(uipages::kHud);
    if (round == g_noticesRound && g_noticesSent == kit::g_noticeSeq) return;
    uipages::Array add;
    for (const kit::Notice& n : kit::g_notices) {
        if ((round == g_noticesRound && n.seq <= g_noticesSent) || now - n.born >= kit::kNoticeMs) continue;
        add.add(uipages::Object().text("strong", n.strong).text("text", n.rest).colour("color", n.colour)
            .whole("left", static_cast<int64_t>(kit::kNoticeMs - (now - n.born))).str());
    }
    g_noticesRound = round;
    g_noticesSent = kit::g_noticeSeq;
    if (!add.empty()) nui::message(g_pages.drawer(uipages::kHud), uipages::Object("vimp:notices").raw("add", add.str()).str());
}

// `v` null: no badge now.
void feedBadge(const kit::BadgeView* v) {
    uipages::Object m("vimp:status");
    m.flag("show", v != nullptr);
    if (v) {
        // The ping is a new number every second: the badge says it every other one.
        static int ping = 0;
        static uint64_t pingAt = 0;
        if (g_now - pingAt > 2000) ping = v->ping, pingAt = g_now;
        std::string main = v->server, said;
        if (v->link == 0) main = "Connecting to " + v->server, said = v->reason;
        if (v->link == 2) main = "No answer from " + v->server;
        if (v->link == 3) main = "Refused by " + v->server, said = v->reason;
        if (v->link == 4) main = "Disconnected from " + v->server;
        const bool in = v->link == 1;
        m.text("main", main).text("name", in ? v->name : "").text("ping", in ? std::to_string(ping) + " ms" : "")
            .colour("pingColor", kit::pingColour(ping)).text("version", v->ver).flag("otherVersion", v->verWarn)
            .text("said", said).colour("color", in ? kit::kOk : v->link == 0 ? kit::kWarn : kit::kDanger).flag("waiting", !in);
    }
    tell(uipages::kHud, "status", m.str());
}

// `v` null: no box. True: the page shows it; false: it did not say so in time, so the box is drawn here.
bool feedLost(const kit::LostView* v, uint64_t now) {
    if (!pageDraws(uipages::kHud)) {
        g_lostWaiting = 0;
        return false;
    }
    uipages::Object m("vimp:lost");
    m.flag("show", v != nullptr);
    if (v) m.text("title", v->title()).text("text", v->text()).number("left", v->dropped ? -1 : std::round(v->frac * 40) / 40, 3);
    const std::string json = m.str();
    if (g_pages.news(uipages::kHud, "lost", json)) {
        nui::message(g_pages.drawer(uipages::kHud), json);
        if (v && !g_lostWaiting) g_lostWaiting = now;
    }
    if (!v) g_lostWaiting = 0;
    return !g_lostWaiting || now - g_lostWaiting < uipages::kLostAckMs;
}

// Once a frame, before anything is drawn.
void feedPages(uint64_t now) {
    ownPages(now);
    for (int part = 0; part < uipages::kParts; ++part) {
        const std::string page = pageDraws(part) ? g_pages.drawer(part) : std::string();
        if (page == g_fed[part]) continue;
        static const char* const what[] = {"the notices, the badge and the connection box", "the chat", "the player list"};
        logf("ui: %s: %s", what[part], page.empty() ? "drawn by vimp.dll" : ("drawn by the page " + page).c_str());
        g_fed[part] = page;
    }
    if (pageDraws(uipages::kHud)) {
        tell(uipages::kHud, "look", lookJson(true));
        feedNotices(now);
    }
    if (pageDraws(uipages::kChat)) feedChat(now);
    if (pageDraws(uipages::kPlayers)) tell(uipages::kPlayers, "look", lookJson(false));
    feedTyping();
}

// ---- what the pages and the scripts say (scripts.h, onInterfacePages) ----
bool pageCalled(const std::string& page, const std::string& name, const std::string& body) {
    if (name == "vimp-ready") return g_pages.ready(page);
    if (name == "vimp-lost-shown" && g_pages.has(uipages::kHud, page)) {
        g_lostWaiting = 0;
        return true;
    }
    if ((name != "vimp-chat-send" && name != "vimp-chat-close") || !g_pages.has(uipages::kChat, page)) return false;
    if (page != g_typingPage || !g_typing) return true;  // it was closed from here meanwhile
    if (name == "vimp-chat-send") {
        chatedit::Line line;  // cleans it and cuts it as the native entry line does
        line.insert(body, kMaxChatChars);
        if (!line.text.empty()) sendChat(line.text);
        doneTyping(VK_RETURN);
    } else {
        doneTyping(body == "Enter" ? VK_RETURN : VK_ESCAPE);
    }
    return true;
}

scripts::InterfacePages interfacePages() {
    scripts::InterfacePages p;
    p.claim = [](const std::string& part, const std::string& res) {
        const int at = uipages::partOf(part);
        if (at < 0 || !nui::hasPage(res)) return false;
        g_pages.claim(at, res, nowMs());
        logf("ui: %s asks to draw %s", res.c_str(), part.c_str());
        return true;
    };
    p.stopped = [](const std::string& res) { g_pages.drop(res); };
    p.called = pageCalled;
    return p;
}
