// Chromium (CEF) for the Mac page host: a browser per page, drawn off-screen. Chromium cannot make a window of its own
// see-through, so its pictures (IOSurfaces) are copied on the GPU into ones of ours and shown by a layer.
#import "VimpCef.h"

#import <CoreVideo/CoreVideo.h>
#import <IOSurface/IOSurface.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>

#include "shared.h"

#include "include/cef_application_mac.h"
#include "include/cef_browser.h"
#include "include/cef_client.h"
#include "include/cef_parser.h"
#include "include/cef_task.h"
#include "include/wrapper/cef_library_loader.h"

#include <algorithm>
#include <atomic>
#include <cstring>
#include <set>
#include <string>
#include <vector>

@implementation VimpCefAnswer
@end

@interface VimpCefApplication : NSApplication <CefAppProtocol>
@end
@implementation VimpCefApplication {
    BOOL _handling;
}
- (BOOL)isHandlingSendEvent { return _handling; }
- (void)setHandlingSendEvent:(BOOL)handling { _handling = handling; }
- (void)sendEvent:(NSEvent*)event {
    CefScopedSendingEvent scope;
    [super sendEvent:event];
}
- (void)terminate:(id)sender { VimpCefStop(); }
@end

@interface VimpCefView ()
- (void)created:(CefRefPtr<CefBrowser>)browser;
- (void)accelerated:(IOSurfaceRef)surface visible:(CefRect)visible popup:(BOOL)popup;
- (void)pixels:(const void*)bytes width:(int)width height:(int)height popup:(BOOL)popup;
- (void)popupShown:(BOOL)shown;
- (void)popupAt:(CefRect)rect;
- (void)tick;
@property(nonatomic, readonly, weak) id<VimpCefOwner> owner;
@property(nonatomic, readonly) NSString* scheme;
@end

namespace {

NSString* ns(const CefString& s) { return [NSString stringWithUTF8String:s.ToString().c_str()] ?: @""; }
std::string utf8(NSString* s) { return s.UTF8String ?: ""; }

std::set<int> openBrowsers;  // main thread, which is CEF's UI thread
bool stopping = false;
NSString* scratch = nil;
bool usePixels = false;

/// The screen asks for every picture. Chromium's own clock for off-screen pages is a plain timer that runs against the
/// screen's: asked for 60 pictures a second it gave a page 27 to 43 (macOS 26, M1).
NSHashTable<VimpCefView*>* const views = [NSHashTable weakObjectsHashTable];
std::atomic<bool> ticking{false};
NSInteger ownClock = 0;  // pictures a second by Chromium's timer instead, to measure with (VIMP_NUI_CEF_FPS)

CVReturn onScreen(CVDisplayLinkRef, const CVTimeStamp*, const CVTimeStamp*, CVOptionFlags, CVOptionFlags*, void*) {
    if (ticking.exchange(true)) return kCVReturnSuccess;  // the main thread is behind: never queue up
    dispatch_async(dispatch_get_main_queue(), ^{
        ticking = false;
        for (VimpCefView* view in views.allObjects) [view tick];
    });
    return kCVReturnSuccess;
}

void quitWhenClosed() {
    if (stopping && openBrowsers.empty()) CefQuitMessageLoop();
}

/// A file of a resource, answered by the host on the main thread.
class File final : public CefResourceHandler {
public:
    explicit File(VimpCefView* view) : view_(view) {}
    bool Open(CefRefPtr<CefRequest> request, bool& now, CefRefPtr<CefCallback> callback) override {
        now = false;
        NSString* address = ns(request->GetURL());
        NSString* range = ns(request->GetHeaderByName("Range"));
        CefRefPtr<File> self = this;
        dispatch_async(dispatch_get_main_queue(), ^{
            self->Fill(address, range);
            callback->Continue();
        });
        return true;
    }
    void GetResponseHeaders(CefRefPtr<CefResponse> response, int64_t& length, CefString&) override {
        response->SetStatus(status_);
        response->SetStatusText(status_ == 404 ? "Not Found" : status_ == 206 ? "Partial Content" : "OK");
        response->SetMimeType(mime_);
        if (!charset_.empty()) response->SetCharset(charset_);
        response->SetHeaderMap(headers_);
        length = static_cast<int64_t>(body_.length);
    }
    bool Skip(int64_t bytes, int64_t& skipped, CefRefPtr<CefResourceSkipCallback>) override {
        // CEF asks a ranged answer to go to the range's start; the host has cut it there already.
        if (status_ == 206 && !acknowledged_) {
            acknowledged_ = true;
            skipped = bytes;
            return true;
        }
        if (bytes < 0 || static_cast<NSUInteger>(bytes) > body_.length - at_) {
            skipped = -2;
            return false;
        }
        at_ += static_cast<NSUInteger>(bytes);
        skipped = bytes;
        return true;
    }
    bool Read(void* out, int wanted, int& read, CefRefPtr<CefResourceReadCallback>) override {
        read = 0;
        if (wanted <= 0 || at_ >= body_.length) return false;
        const NSUInteger n = std::min<NSUInteger>(static_cast<NSUInteger>(wanted), body_.length - at_);
        std::memcpy(out, static_cast<const char*>(body_.bytes) + at_, n);
        at_ += n;
        read = static_cast<int>(n);
        return true;
    }
    void Cancel() override {}

private:
    void Fill(NSString* address, NSString* range) {
        NSURL* url = [NSURL URLWithString:address];
        id<VimpCefOwner> owner = view_.owner;
        VimpCefAnswer* answer = url && owner ? [owner cefAnswer:url range:range.length ? range : nil] : nil;
        if (!answer) return;
        status_ = static_cast<int>(answer.status);
        body_ = answer.body;
        for (NSString* name in answer.headers) headers_.emplace(utf8(name), utf8(answer.headers[name]));
        const std::string type = utf8(answer.headers[@"Content-Type"]);
        mime_ = type.substr(0, type.find(';'));
        const auto charset = type.find("charset=");
        if (charset != std::string::npos) charset_ = type.substr(charset + 8);
    }
    __weak VimpCefView* view_;
    int status_ = 404;
    std::string mime_ = "text/plain", charset_;
    CefResponse::HeaderMap headers_;
    NSData* body_ = [NSData data];
    NSUInteger at_ = 0;
    bool acknowledged_ = false;
    IMPLEMENT_REFCOUNTING(File);
};

class Client final : public CefClient, public CefLifeSpanHandler, public CefRenderHandler, public CefRequestHandler,
                     public CefResourceRequestHandler, public CefLoadHandler, public CefContextMenuHandler,
                     public CefJSDialogHandler, public CefDialogHandler, public CefDownloadHandler,
                     public CefDisplayHandler {
public:
    Client(VimpCefView* view, bool personal)
        : view_(view), scheme_(personal ? "nuip" : "nui"), personal_(personal) {}
    CefRefPtr<CefLifeSpanHandler> GetLifeSpanHandler() override { return this; }
    CefRefPtr<CefRenderHandler> GetRenderHandler() override { return this; }
    CefRefPtr<CefRequestHandler> GetRequestHandler() override { return this; }
    CefRefPtr<CefLoadHandler> GetLoadHandler() override { return this; }
    CefRefPtr<CefContextMenuHandler> GetContextMenuHandler() override { return this; }
    CefRefPtr<CefJSDialogHandler> GetJSDialogHandler() override { return this; }
    CefRefPtr<CefDialogHandler> GetDialogHandler() override { return this; }
    CefRefPtr<CefDownloadHandler> GetDownloadHandler() override { return this; }
    CefRefPtr<CefDisplayHandler> GetDisplayHandler() override { return this; }

    // Life.
    void OnAfterCreated(CefRefPtr<CefBrowser> browser) override {
        openBrowsers.insert(browser->GetIdentifier());
        if (view_ && !stopping) [view_ created:browser];
        else browser->GetHost()->CloseBrowser(true);
    }
    void OnBeforeClose(CefRefPtr<CefBrowser> browser) override {
        openBrowsers.erase(browser->GetIdentifier());
        quitWhenClosed();
    }
    bool OnBeforePopup(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>, int, const CefString& url, const CefString&,
                       WindowOpenDisposition, bool, const CefPopupFeatures&, CefWindowInfo&, CefRefPtr<CefClient>&,
                       CefBrowserSettings&, CefRefPtr<CefDictionaryValue>&, bool*) override {
        if (!personal_) [view_.owner cefOpenOutside:ns(url)];
        return true;
    }

    // Where the page may go: its own files. Frames in it may show the web, as with WebKit.
    bool OnBeforeBrowse(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, CefRefPtr<CefRequest> request, bool gesture,
                        bool) override {
        CefURLParts parts;
        const auto url = request->GetURL();
        std::string scheme = CefParseURL(url, parts) ? CefString(&parts.scheme).ToString() : "";
        if (scheme.empty()) scheme = url.ToString().substr(0, url.ToString().find(':'));
        if (frame->IsMain()) {
            if (scheme == scheme_ || scheme == "about") return false;
            if (!personal_ && gesture) [view_.owner cefOpenOutside:ns(url)];
            return true;
        }
        static const std::set<std::string> frames{"nui", "nuip", "https", "http", "about", "data", "blob"};
        return !frames.count(scheme) || (personal_ && scheme == "nui");
    }
    void OnRenderProcessTerminated(CefRefPtr<CefBrowser>, TerminationStatus, int, const CefString&) override {
        [view_.owner cefRendererGone];
    }
    CefRefPtr<CefResourceRequestHandler> GetResourceRequestHandler(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>,
                                                                   CefRefPtr<CefRequest>, bool, bool, const CefString&,
                                                                   bool&) override {
        return this;
    }
    CefRefPtr<CefResourceHandler> GetResourceHandler(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>,
                                                     CefRefPtr<CefRequest> request) override {
        return request->GetURL().ToString().rfind(scheme_ + "://", 0) == 0 ? new File(view_) : nullptr;
    }

    // What page.js says. Only the resource's own documents have a say (told apart by the browser, not the page).
    bool OnProcessMessageReceived(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, CefProcessId,
                                  CefRefPtr<CefProcessMessage> message) override {
        if (message->GetName() != kTold) return false;
        if (!personal_ && frame->GetURL().ToString().rfind("nui://", 0) == 0)
            [view_.owner cefTold:ns(message->GetArgumentList()->GetString(0)) mainFrame:frame->IsMain()];
        return true;
    }
    void OnLoadEnd(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, int) override {
        if (frame->IsMain() && frame->GetURL().ToString().rfind(scheme_ + "://", 0) == 0) [view_.owner cefLoaded];
    }
    void OnLoadError(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame> frame, ErrorCode code, const CefString& text,
                     const CefString&) override {
        if (frame->IsMain() && code != ERR_ABORTED)
            [view_.owner cefNote:[@"cannot load: " stringByAppendingString:ns(text)]];
    }

    // Nothing of Chromium's may open a window over the game or take the front from it.
    void OnBeforeContextMenu(CefRefPtr<CefBrowser>, CefRefPtr<CefFrame>, CefRefPtr<CefContextMenuParams>,
                             CefRefPtr<CefMenuModel> model) override {
        model->Clear();
    }
    bool OnJSDialog(CefRefPtr<CefBrowser>, const CefString&, JSDialogType, const CefString&, const CefString&,
                    CefRefPtr<CefJSDialogCallback>, bool& suppress) override {
        suppress = true;
        return false;
    }
    bool OnBeforeUnloadDialog(CefRefPtr<CefBrowser>, const CefString&, bool,
                              CefRefPtr<CefJSDialogCallback> callback) override {
        callback->Continue(true, "");
        return true;
    }
    bool OnFileDialog(CefRefPtr<CefBrowser>, FileDialogMode, const CefString&, const CefString&,
                      const std::vector<CefString>&, const std::vector<CefString>&, const std::vector<CefString>&,
                      CefRefPtr<CefFileDialogCallback> callback) override {
        callback->Cancel();
        return true;
    }
    bool CanDownload(CefRefPtr<CefBrowser>, const CefString&, const CefString&) override { return false; }
    // VI:MP draws the arrow; the Mac's own stays as the game left it.
    bool OnCursorChange(CefRefPtr<CefBrowser>, CefCursorHandle, cef_cursor_type_t, const CefCursorInfo&) override {
        return true;
    }

    // Pictures.
    void GetViewRect(CefRefPtr<CefBrowser>, CefRect& rect) override {
        const NSSize size = view_ ? view_.bounds.size : NSZeroSize;
        rect = CefRect(0, 0, std::max(1, static_cast<int>(size.width)), std::max(1, static_cast<int>(size.height)));
    }
    bool GetScreenInfo(CefRefPtr<CefBrowser> browser, CefScreenInfo& info) override {
        const CGFloat scale = view_.window ? view_.window.backingScaleFactor : NSScreen.screens.firstObject.backingScaleFactor;
        CefRect rect;
        GetViewRect(browser, rect);
        info.Set(scale > 0 ? static_cast<float>(scale) : 1.f, 24, 8, false, rect, rect);
        return true;
    }
    bool GetScreenPoint(CefRefPtr<CefBrowser>, int x, int y, int& sx, int& sy) override {
        sx = x;
        sy = y;
        return true;
    }
    void OnPopupShow(CefRefPtr<CefBrowser>, bool show) override { [view_ popupShown:show]; }
    void OnPopupSize(CefRefPtr<CefBrowser>, const CefRect& rect) override { [view_ popupAt:rect]; }
    void OnPaint(CefRefPtr<CefBrowser>, PaintElementType type, const RectList&, const void* bytes, int width,
                 int height) override {
        [view_ pixels:bytes width:width height:height popup:type == PET_POPUP];
    }
    void OnAcceleratedPaint(CefRefPtr<CefBrowser>, PaintElementType type, const RectList&,
                            const CefAcceleratedPaintInfo& info) override {
        [view_ accelerated:static_cast<IOSurfaceRef>(info.shared_texture_io_surface)
                   visible:CefRect(info.extra.visible_rect)
                     popup:type == PET_POPUP];
    }

private:
    __weak VimpCefView* view_;
    const std::string scheme_;
    const bool personal_;
    IMPLEMENT_REFCOUNTING(Client);
};

class App final : public CefApp {
public:
    void OnRegisterCustomSchemes(CefRawPtr<CefSchemeRegistrar> registrar) override { VimpCefSchemes(registrar); }
    void OnBeforeCommandLineProcessing(const CefString& type, CefRefPtr<CefCommandLine> line) override {
        if (!type.empty()) return;
        // As the Windows host: sound without a click, and no slowing down while the game is in front.
        line->AppendSwitchWithValue("autoplay-policy", "no-user-gesture-required");
        line->AppendSwitch("disable-renderer-backgrounding");
        line->AppendSwitch("disable-background-timer-throttling");
        // Nothing of a session is kept, so Chromium needs no key from the player's keychain (macOS would ask for it).
        line->AppendSwitch("use-mock-keychain");
    }

private:
    IMPLEMENT_REFCOUNTING(App);
};

id<MTLDevice> metal() {
    static id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    return device;
}
id<MTLCommandQueue> metalQueue() {
    static id<MTLCommandQueue> queue = [metal() newCommandQueue];
    return queue;
}
id<MTLTexture> textureOf(IOSurfaceRef surface, MTLTextureUsage usage) {
    MTLTextureDescriptor* d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                 width:IOSurfaceGetWidth(surface)
                                                                                height:IOSurfaceGetHeight(surface)
                                                                             mipmapped:NO];
    d.storageMode = metal().hasUnifiedMemory ? MTLStorageModeShared : MTLStorageModeManaged;
    d.usage = usage;
    return [metal() newTextureWithDescriptor:d iosurface:surface plane:0];
}

/// Our own pictures of a page: three, so one is never written while the screen still shows it.
struct Pictures {
    IOSurfaceRef surfaces[3] = {};
    int next = 0, width = 0, height = 0;
    ~Pictures() { drop(); }
    void drop() {
        for (auto& s : surfaces) {
            if (s) CFRelease(s);
            s = nullptr;
        }
    }
    IOSurfaceRef take(int w, int h) {
        if (w <= 0 || h <= 0) return nullptr;
        if (w != width || h != height) {
            drop();
            width = w;
            height = h;
        }
        for (int i = 0; i < 3; i++) {
            const int at = (next + i) % 3;
            if (!surfaces[at])
                surfaces[at] = IOSurfaceCreate((__bridge CFDictionaryRef) @{
                    (id)kIOSurfaceWidth : @(w),
                    (id)kIOSurfaceHeight : @(h),
                    (id)kIOSurfaceBytesPerElement : @4,
                    (id)kIOSurfacePixelFormat : @((uint32_t)'BGRA'),
                });
            if (surfaces[at] && !IOSurfaceIsInUse(surfaces[at])) {
                next = (at + 1) % 3;
                return surfaces[at];
            }
        }
        const int at = next;
        next = (next + 1) % 3;
        return surfaces[at];
    }
};

}  // namespace

@implementation VimpCefView {
    CefRefPtr<Client> _client;
    CefRefPtr<CefBrowser> _browser;
    std::vector<std::string> _early;  // scripts for a browser that is still being made
    BOOL _shown, _focus, _closed;
    CALayer* _page;
    CALayer* _popup;
    CefRect _popupRect;
    Pictures _pagePictures, _popupPictures;
}

- (instancetype)initWithOwner:(id<VimpCefOwner>)owner scheme:(NSString*)scheme script:(NSString*)script url:(NSString*)url {
    if (!(self = [super initWithFrame:NSMakeRect(0, 0, 640, 360)])) return nil;
    _owner = owner;
    _scheme = [scheme copy];
    CALayer* root = [CALayer layer];
    self.layer = root;  // before wantsLayer: the layer is ours, not AppKit's
    self.wantsLayer = YES;
    _page = [CALayer layer];
    _popup = [CALayer layer];
    _popup.hidden = YES;
    for (CALayer* layer in @[ _page, _popup ]) {
        layer.contentsGravity = kCAGravityTopLeft;  // while the size changes, the old picture is not stretched
        layer.actions = @{@"contents" : NSNull.null, @"bounds" : NSNull.null, @"position" : NSNull.null, @"hidden" : NSNull.null};
        [root addSublayer:layer];
    }
    _client = new Client(self, [scheme isEqualToString:@"nuip"]);
    CefWindowInfo window;
    window.SetAsWindowless(nullptr);
    window.shared_texture_enabled = !usePixels;
    window.external_begin_frame_enabled = ownClock <= 0;
    CefBrowserSettings settings;
    // The most it may give. With the screen as the clock it has to be above the screen's rate, or Chromium drops
    // pictures that come a moment early.
    const NSInteger screen = std::max<NSInteger>(NSScreen.screens.firstObject.maximumFramesPerSecond, 60);
    settings.windowless_frame_rate = static_cast<int>(ownClock > 0 ? ownClock : 2 * screen);
    settings.background_color = 0;
    auto extra = CefDictionaryValue::Create();
    if (script) extra->SetString(kScript, utf8(script));
    if (!CefBrowserHost::CreateBrowser(window, _client, utf8(url), settings, extra, nullptr))
        [owner cefNote:@"Chromium could not make a page"];
    [views addObject:self];
    return self;
}

- (void)created:(CefRefPtr<CefBrowser>)browser {
    if (_closed) {
        browser->GetHost()->CloseBrowser(true);
        return;
    }
    _browser = browser;
    browser->GetHost()->WasHidden(!_shown);
    browser->GetHost()->SetFocus(_focus);
    for (const auto& script : _early) browser->GetMainFrame()->ExecuteJavaScript(script, "", 0);
    _early.clear();
}

- (void)tick {
    if (_browser && _shown) _browser->GetHost()->SendExternalBeginFrame();
}

- (void)place {
    const CGFloat scale = self.window ? self.window.backingScaleFactor : NSScreen.screens.firstObject.backingScaleFactor;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    _page.contentsScale = _popup.contentsScale = scale;
    _page.frame = self.bounds;
    // Layers count from the bottom, pages from the top.
    _popup.frame = NSMakeRect(_popupRect.x, NSHeight(self.bounds) - _popupRect.y - _popupRect.height, _popupRect.width, _popupRect.height);
    [CATransaction commit];
}
- (void)setFrameSize:(NSSize)size {
    const BOOL changed = !NSEqualSizes(size, self.frame.size);
    [super setFrameSize:size];
    [self place];
    if (changed && _browser) _browser->GetHost()->WasResized();
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self place];
    if (_browser) _browser->GetHost()->NotifyScreenInfoChanged();
}

- (void)show:(IOSurfaceRef)surface popup:(BOOL)popup {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    (popup ? _popup : _page).contents = (__bridge id)surface;
    [CATransaction commit];
    [CATransaction flush];
    if (!popup) _pictures++;
}

- (void)accelerated:(IOSurfaceRef)from visible:(CefRect)visible popup:(BOOL)popup {
    if (_closed || !from) return;
    const CFTimeInterval began = CACurrentMediaTime();
    IOSurfaceRef to = (popup ? _popupPictures : _pagePictures).take(visible.width, visible.height);
    id<MTLTexture> source = textureOf(from, MTLTextureUsageShaderRead);
    id<MTLTexture> target = to ? textureOf(to, MTLTextureUsageRenderTarget) : nil;
    if (!source || !target) return;
    id<MTLCommandBuffer> work = [metalQueue() commandBuffer];
    id<MTLBlitCommandEncoder> copy = [work blitCommandEncoder];
    [copy copyFromTexture:source
              sourceSlice:0
              sourceLevel:0
             sourceOrigin:MTLOriginMake(visible.x, visible.y, 0)
               sourceSize:MTLSizeMake(visible.width, visible.height, 1)
                toTexture:target
         destinationSlice:0
         destinationLevel:0
        destinationOrigin:MTLOriginMake(0, 0, 0)];
    [copy endEncoding];
    [work commit];
    // Chromium takes its picture back when this returns.
    [work waitUntilCompleted];
    if (work.status == MTLCommandBufferStatusCompleted) [self show:to popup:popup];
    _copying += CACurrentMediaTime() - began;
}

- (void)pixels:(const void*)bytes width:(int)width height:(int)height popup:(BOOL)popup {
    if (_closed || !bytes) return;
    const CFTimeInterval began = CACurrentMediaTime();
    IOSurfaceRef to = (popup ? _popupPictures : _pagePictures).take(width, height);
    if (!to || IOSurfaceLock(to, 0, nullptr) != kIOReturnSuccess) return;
    auto* out = static_cast<char*>(IOSurfaceGetBaseAddress(to));
    const size_t row = IOSurfaceGetBytesPerRow(to), wanted = static_cast<size_t>(width) * 4;
    for (int y = 0; y < height; y++) std::memcpy(out + row * y, static_cast<const char*>(bytes) + wanted * y, wanted);
    IOSurfaceUnlock(to, 0, nullptr);
    [self show:to popup:popup];
    _copying += CACurrentMediaTime() - began;
}

- (void)popupShown:(BOOL)shown {
    _popup.hidden = !shown;
    if (!shown) _popup.contents = nil;
}
- (void)popupAt:(CefRect)rect {
    _popupRect = rect;
    [self place];
}

- (void)run:(NSString*)script {
    if (_browser) _browser->GetMainFrame()->ExecuteJavaScript(utf8(script), "", 0);
    else if (!_closed) _early.push_back(utf8(script));
}
- (void)reload {
    if (_browser) _browser->Reload();
}
- (void)shown:(BOOL)shown {
    if (_shown == shown) return;
    _shown = shown;
    if (_browser) _browser->GetHost()->WasHidden(!shown);
}
- (void)focus:(BOOL)focus {
    if (_focus == focus) return;
    _focus = focus;
    if (_browser) _browser->GetHost()->SetFocus(focus);
}

static CefMouseEvent at(int x, int y, uint32_t flags) {
    CefMouseEvent e;
    e.x = x;
    e.y = y;
    e.modifiers = flags;
    return e;
}
- (void)mouseMoveX:(int)x y:(int)y flags:(uint32_t)flags {
    if (_browser) _browser->GetHost()->SendMouseMoveEvent(at(x, y, flags), false);
}
- (void)mouseButton:(int)button down:(BOOL)down clicks:(int)clicks x:(int)x y:(int)y flags:(uint32_t)flags {
    const auto which = button == 0 ? MBT_LEFT : button == 1 ? MBT_MIDDLE : MBT_RIGHT;
    if (_browser) _browser->GetHost()->SendMouseClickEvent(at(x, y, flags), which, !down, clicks);
}
- (void)wheelX:(int)x y:(int)y dx:(int)dx dy:(int)dy flags:(uint32_t)flags {
    if (_browser) _browser->GetHost()->SendMouseWheelEvent(at(x, y, flags), dx, dy);
}

- (void)key:(NSDictionary<NSString*, id>*)event {
    if (!_browser) return;
    NSData* json = [NSJSONSerialization dataWithJSONObject:event options:0 error:nil];
    if (!json) return;
    auto value = CefParseJSON(json.bytes, json.length, JSON_PARSER_RFC);
    if (value && value->GetType() == VTYPE_DICTIONARY)
        _browser->GetHost()->ExecuteDevToolsMethod(0, "Input.dispatchKeyEvent", value->GetDictionary()->Copy(false));
}

- (void)openDevTools {
    if (_browser) _browser->GetHost()->ShowDevTools(CefWindowInfo(), nullptr, CefBrowserSettings(), CefPoint());
}

- (NSBitmapImageRep*)picture {
    IOSurfaceRef surface = (__bridge IOSurfaceRef)_page.contents;
    if (!surface) return nil;
    const size_t width = IOSurfaceGetWidth(surface), height = IOSurfaceGetHeight(surface);
    if (IOSurfaceLock(surface, kIOSurfaceLockReadOnly, nullptr) != kIOReturnSuccess) return nil;
    CGColorSpaceRef colors = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(IOSurfaceGetBaseAddress(surface), width, height, 8, IOSurfaceGetBytesPerRow(surface), colors,
                                                 static_cast<uint32_t>(kCGImageAlphaPremultipliedFirst) | static_cast<uint32_t>(kCGBitmapByteOrder32Little));
    CGImageRef image = context ? CGBitmapContextCreateImage(context) : nullptr;
    NSBitmapImageRep* rep = image ? [[NSBitmapImageRep alloc] initWithCGImage:image] : nil;
    if (image) CGImageRelease(image);
    if (context) CGContextRelease(context);
    CGColorSpaceRelease(colors);
    IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, nullptr);
    return rep;
}

- (void)close {
    if (_closed) return;
    _closed = YES;
    if (_browser) _browser->GetHost()->CloseBrowser(true);
    _browser = nullptr;
    _client = nullptr;
}
@end

BOOL VimpCefStart(void) {
    static CefScopedLibraryLoader loader;
    if (!loader.LoadInMain()) return NO;
    [VimpCefApplication sharedApplication];
    usePixels = [NSProcessInfo.processInfo.environment[@"VIMP_NUI_CEF_PIXELS"] isEqualToString:@"1"] || !metal();
    ownClock = [NSProcessInfo.processInfo.environment[@"VIMP_NUI_CEF_FPS"] integerValue];
    // Chromium keeps a lock and little else here; pages themselves stay in memory. It goes with the program.
    scratch = [NSTemporaryDirectory() stringByAppendingPathComponent:[NSString stringWithFormat:@"vimp-nui-cef-%d", getpid()]];
    if (![NSFileManager.defaultManager createDirectoryAtPath:scratch
                                 withIntermediateDirectories:YES
                                                  attributes:@{NSFilePosixPermissions : @0700}
                                                       error:nil])
        return NO;
    CefSettings settings;
    settings.windowless_rendering_enabled = true;
    settings.disable_signal_handlers = true;  // the host has its own (SIGTERM, SIGUSR1)
    settings.log_severity = LOGSEVERITY_WARNING;
    CefString(&settings.root_cache_path) = utf8(scratch);
    CefString(&settings.log_file) = utf8([scratch stringByAppendingPathComponent:@"chromium.log"]);
    static char name[] = "vimp-nui-host";
    static char* arguments[] = {name, nullptr};
    if (!CefInitialize(CefMainArgs(1, arguments), settings, new App, nullptr)) return NO;
    static CVDisplayLinkRef screen = nullptr;
    if (ownClock <= 0 && (CVDisplayLinkCreateWithActiveCGDisplays(&screen) != kCVReturnSuccess ||
                          CVDisplayLinkSetOutputCallback(screen, onScreen, nullptr) != kCVReturnSuccess ||
                          CVDisplayLinkStart(screen) != kCVReturnSuccess))
        ownClock = 2 * 60;  // no screen to ask: better Chromium's clock than no picture
    return YES;
}

void VimpCefRun(void) {
    CefRunMessageLoop();
    CefShutdown();
    [NSFileManager.defaultManager removeItemAtPath:scratch error:nil];
    _exit(0);
}

void VimpCefStop(void) {
    if (stopping) return;
    stopping = true;
    // The launcher does not wait for Chromium: whatever still hangs after this is left to end by itself.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        [NSFileManager.defaultManager removeItemAtPath:scratch error:nil];
        _exit(0);
    });
    quitWhenClosed();
}
