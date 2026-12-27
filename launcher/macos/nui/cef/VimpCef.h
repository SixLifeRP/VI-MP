// The Chromium (CEF) half of a page for the Mac page host, as Swift sees it. Everything here is for the main thread.
#pragma once
#import <AppKit/AppKit.h>

NS_ASSUME_NONNULL_BEGIN

@class VimpCefView;

/// What a page gets for an address of its own (nui:// or nuip://).
@interface VimpCefAnswer : NSObject
@property(nonatomic) NSInteger status;
@property(nonatomic, copy) NSDictionary<NSString*, NSString*>* headers;
@property(nonatomic, copy) NSData* body;
@end

@protocol VimpCefOwner <NSObject>
- (VimpCefAnswer*)cefAnswer:(NSURL*)url range:(nullable NSString*)range;
/// page.js called (JSON), from a frame of the page's own scheme.
- (void)cefTold:(NSString*)json mainFrame:(BOOL)mainFrame;
/// The page asked for an address outside: a link it followed, or a new window.
- (void)cefOpenOutside:(NSString*)url;
- (void)cefLoaded;
- (void)cefNote:(NSString*)text;
- (void)cefRendererGone;
@end

/// One browser drawn off-screen into this view, see-through where the page is.
@interface VimpCefView : NSView
@property(nonatomic, readonly) NSUInteger pictures;  // how many pictures of the page were shown
@property(nonatomic, readonly) double copying;       // seconds spent copying them, of the main thread
- (instancetype)initWithOwner:(id<VimpCefOwner>)owner
                       scheme:(NSString*)scheme
                       script:(nullable NSString*)script
                          url:(NSString*)url;
- (void)run:(NSString*)script;
- (void)reload;
- (void)shown:(BOOL)shown;
- (void)focus:(BOOL)focus;
/// Buttons: 0 left, 1 middle, 2 right. `flags` are cef_event_flags_t. Points from the top left.
- (void)mouseMoveX:(int)x y:(int)y flags:(uint32_t)flags;
- (void)mouseButton:(int)button down:(BOOL)down clicks:(int)clicks x:(int)x y:(int)y flags:(uint32_t)flags;
- (void)wheelX:(int)x y:(int)y dx:(int)dx dy:(int)dy flags:(uint32_t)flags;
/// A key, as the DevTools protocol's Input.dispatchKeyEvent takes it. It carries the editing command (moveLeft,
/// copy...) that AppKit would give Chromium on a Mac: no AppKit event exists for a key the game hands over.
- (void)key:(NSDictionary<NSString*, id>*)event;
- (void)openDevTools;
- (nullable NSBitmapImageRep*)picture;
- (void)close;
@end

#ifdef __cplusplus
extern "C" {
#endif
/// Loads Chromium and makes the application object. Call before anything touches NSApplication.
BOOL VimpCefStart(void);
/// The application's loop, until VimpCefStop. Ends the process.
void VimpCefRun(void) __attribute__((noreturn));
void VimpCefStop(void);
#ifdef __cplusplus
}
#endif

NS_ASSUME_NONNULL_END
