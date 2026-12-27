// uipages_test: uipages.h (which page draws each part of VI:MP's interface, and what it is told).
#include "uipages.h"

#include <cstdio>

namespace {
int g_failed = 0;
void check(bool ok, const char* what) {
    std::printf("  %s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_failed;
}
}  // namespace

int main() {
    using namespace uipages;
    const std::string hud = ownPage(kHud), chat = ownPage(kChat), players = ownPage(kPlayers);
    {
        check(partOf("chat") == kChat && partOf("playerlist") == kPlayers, "the chat and the list are on offer");
        check(partOf("hud") == -1 && partOf("") == -1, "the HUD is not");
        check(!script_guard::validResourceName(chat) && !script_guard::validResourceName("VIMP-UI-HUD") &&
                  !script_guard::validResourceName(players),
              "no resource takes the name of a page of ours");
        check(script_guard::validResourceName("chat") && script_guard::validResourceName("vimp-ui-chat2"), "others are free");
    }
    {   // A server whose resources are older than their pages.
        Pages p;
        check(p.drawer(kChat).empty() && p.drawer(kHud).empty(), "nothing is drawn by a page before one is ready");
        check(p.wantsOwn(kHud, false, 0), "the HUD does not wait for the resources");
        check(!p.wantsOwn(kChat, false, 0) && p.wantsOwn(kChat, true, 0), "the chat waits for them, then ours opens");
        check(p.ready(chat) && p.drawer(kChat) == chat && p.drawer(kPlayers).empty(), "ours draws once it said it is ready");
        p.gone(chat);
        check(p.drawer(kChat).empty(), "and no more once it went");
    }
    {   // The server's resource has the page.
        Pages p;
        p.claim(kChat, "chat", 1000);
        check(!p.wantsOwn(kChat, true, 1500), "ours does not open while the resource's page loads");
        check(p.wantsOwn(kChat, true, 1001 + kOwnerMs), "ours covers for one that never says it is ready");
        p.ready(chat);
        const uint32_t before = p.round(kChat);
        check(p.ready("chat") && p.drawer(kChat) == "chat", "the resource's takes over when it does");
        check(p.round(kChat) != before && !p.wantsOwn(kChat, true, 99999), "it is told everything, and ours goes");
        const uint32_t had = p.round(kChat);
        p.gone(chat);
        check(p.round(kChat) == had && p.drawer(kChat) == "chat", "ours going changes nothing for it");
        p.drop("chat");
        check(p.drawer(kChat).empty() && p.wantsOwn(kChat, true, 0), "the resource stopped: ours again");
        p.claim(kHud, "chat", 0);
        p.ready("chat");
        check(p.drawer(kHud).empty(), "no resource gets the HUD");
    }
    {   // Asked for long after the page loaded.
        Pages p;
        check(!p.ready("mychat"), "a page that draws nothing of ours is not ours");
        p.claim(kChat, "mychat", 60000);
        check(p.drawer(kChat) == "mychat", "its page was there already");
        p.claim(kChat, "other", 61000);
        check(p.drawer(kChat).empty() && !p.has(kChat, "mychat") && p.has(kChat, "other"), "the last one to ask has it");
    }
    {   // Told only what changed.
        Pages p;
        p.ready(hud);
        check(p.news(kHud, "status", "{1}") && !p.news(kHud, "status", "{1}"), "the same words are said once");
        check(p.news(kHud, "lost", "{1}") && p.news(kHud, "status", "{2}"), "each about its own");
        p.ready(hud);
        check(p.news(kHud, "status", "{2}"), "a page that loaded again hears it all again");
    }
    {
        Array rows;
        check(rows.empty() && rows.str() == "[]", "an empty list");
        rows.add(Object().text("name", "a\"b\n<i>\xC3\xB1").flag("me", true).colour("color", 0x00FF0A).str());
        rows.add(Object().number("health", 0.5).whole("dist", -1).number("odd", 1e300).str());
        check(rows.str() == "[{\"name\":\"a\\\"b\\u000a<i>\xC3\xB1\",\"me\":true,\"color\":\"#00ff0a\"},{\"health\":0.50,\"dist\":-1,\"odd\":0.00}]",
              "the JSON of a list");
        if (g_failed) std::printf("%s\n", rows.str().c_str());
    }
    std::printf(g_failed ? "uipages_test: %d FAILED\n" : "uipages_test: ok\n", g_failed);
    return g_failed != 0;
}
