// Chromium's other processes (renderer, GPU, network). CEF starts this program from the helper bundles in
// Contents/Frameworks. In a renderer it puts page.js first into every document of a resource.
#include "shared.h"

#include "include/cef_render_process_handler.h"
#include "include/cef_sandbox_mac.h"
#include "include/cef_v8.h"
#include "include/wrapper/cef_library_loader.h"

#include <map>
#include <string>

namespace {

bool resource(CefRefPtr<CefFrame> frame) { return frame && frame->GetURL().ToString().rfind("nui://", 0) == 0; }

class Tell final : public CefV8Handler {
public:
    explicit Tell(CefRefPtr<CefFrame> frame) : frame_(frame) {}
    bool Execute(const CefString&, CefRefPtr<CefV8Value>, const CefV8ValueList& args, CefRefPtr<CefV8Value>&,
                 CefString&) override {
        if (args.size() != 1 || !args[0]->IsString() || !frame_->IsValid()) return false;
        auto message = CefProcessMessage::Create(kTold);
        message->GetArgumentList()->SetString(0, args[0]->GetStringValue());
        frame_->SendProcessMessage(PID_BROWSER, message);
        return true;
    }

private:
    CefRefPtr<CefFrame> frame_;
    IMPLEMENT_REFCOUNTING(Tell);
};

class App final : public CefApp, public CefRenderProcessHandler {
public:
    CefRefPtr<CefRenderProcessHandler> GetRenderProcessHandler() override { return this; }
    void OnRegisterCustomSchemes(CefRawPtr<CefSchemeRegistrar> registrar) override { VimpCefSchemes(registrar); }
    void OnBrowserCreated(CefRefPtr<CefBrowser> browser, CefRefPtr<CefDictionaryValue> extra) override {
        if (extra && extra->HasKey(kScript)) scripts_[browser->GetIdentifier()] = extra->GetString(kScript);
    }
    void OnBrowserDestroyed(CefRefPtr<CefBrowser> browser) override { scripts_.erase(browser->GetIdentifier()); }
    void OnContextCreated(CefRefPtr<CefBrowser> browser, CefRefPtr<CefFrame> frame,
                          CefRefPtr<CefV8Context> context) override {
        const auto script = scripts_.find(browser->GetIdentifier());
        if (script == scripts_.end() || !resource(frame)) return;
        // page.js takes this away again before the page's own scripts run.
        context->GetGlobal()->SetValue("__vimpPost", CefV8Value::CreateFunction("__vimpPost", new Tell(frame)),
                                       V8_PROPERTY_ATTRIBUTE_DONTENUM);
        CefRefPtr<CefV8Value> result;
        CefRefPtr<CefV8Exception> error;
        if (!context->Eval(script->second, "vimp:page.js", 1, result, error) && error)
            LOG(ERROR) << "page.js: " << error->GetMessage().ToString();
    }

private:
    std::map<int, CefString> scripts_;
    IMPLEMENT_REFCOUNTING(App);
};

}  // namespace

int main(int argc, char* argv[]) {
    CefScopedSandboxContext sandbox;  // goes up before anything of Chromium's runs
    if (!sandbox.Initialize(argc, argv)) return 1;
    CefScopedLibraryLoader library;
    if (!library.LoadInHelper()) return 1;
    return CefExecuteProcess(CefMainArgs(argc, argv), new App, nullptr);
}
