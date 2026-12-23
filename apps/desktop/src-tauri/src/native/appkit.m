// AppKit operations are synchronous and main-thread-only. Rust retains one
// window reference for the lifetime of its entry in the desktop registry.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <UserNotifications/UserNotifications.h>
#import <objc/runtime.h>

extern void otto_window_event(const char *label, int event);
extern void otto_notification_result(uint64_t id, int result);
typedef struct { double x, y, width, height; } Frame;
typedef struct { Frame frame, visible; double scale; } Screen;
typedef struct {
    Frame frame, content;
    double scale;
    int screen;
    bool key, visible, zoomed, full, top, minimized;
} WindowState;

static double desktopHeight(void) { return NSMaxY(NSScreen.screens.firstObject.frame); }
static Frame topDown(NSRect r) {
    return (Frame){NSMinX(r), desktopHeight() - NSMaxY(r), r.size.width, r.size.height};
}

@interface OttoPanel : NSPanel
@end
@implementation OttoPanel
- (BOOL)canBecomeKeyWindow { return YES; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

@interface OttoObserver : NSObject <NSWindowDelegate>
@property(copy) NSString *label;
@end
@implementation OttoObserver
- (BOOL)windowShouldClose:(NSWindow *)window {
    otto_window_event(self.label.UTF8String, 0);
    return NO; // The owner closes after pane return and unsaved-editor checks.
}
- (void)moved:(NSNotification *)note { otto_window_event(self.label.UTF8String, 1); }
- (void)resized:(NSNotification *)note { otto_window_event(self.label.UTF8String, 2); }
- (void)blur:(NSNotification *)note { otto_window_event(self.label.UTF8String, 3); }
- (void)dealloc { [NSNotificationCenter.defaultCenter removeObserver:self]; }
@end

static char observerKey;
// The WKWebView message for a title-bar gesture arrives after AppKit has
// handled mouseDown. NSApp.currentEvent can already be an unrelated event.
// Keep only the press in our own window, and only while that button is down.
static NSEvent *dragStart;
static void observeDragStart(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp
            handler:^NSEvent *(NSEvent *event) {
                dragStart = event.type == NSEventTypeLeftMouseDown && event.window &&
                    objc_getAssociatedObject(event.window, &observerKey) ? event : nil;
                return event;
            }];
    });
}
static void observe(NSWindow *w, const char *label, BOOL primary) {
    observeDragStart();
    OttoObserver *o = [OttoObserver new];
    o.label = @(label);
    objc_setAssociatedObject(w, &observerKey, o, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    if (!primary) w.delegate = o; // Rune owns its primary window delegate.
    NSNotificationCenter *nc = NSNotificationCenter.defaultCenter;
    [nc addObserver:o selector:@selector(moved:) name:NSWindowDidMoveNotification object:w];
    [nc addObserver:o selector:@selector(resized:) name:NSWindowDidResizeNotification object:w];
    [nc addObserver:o selector:@selector(blur:) name:NSWindowDidResignKeyNotification object:w];
}

void *otto_primary(void *container) {
    NSWindow *w = ((__bridge NSView *)container).window;
    if (!w) return NULL;
    observe(w, "main", YES);
    return (__bridge_retained void *)w;
}

void *otto_create(const char *label, const char *title, double width, double height,
                  double minWidth, double minHeight, bool panel, bool overlay, bool transparent) {
    NSRect r = NSMakeRect(0, 0, width, height);
    NSWindow *w;
    if (panel) {
        OttoPanel *p = [[OttoPanel alloc] initWithContentRect:r
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        p.floatingPanel = YES;
        p.becomesKeyOnlyIfNeeded = NO;
        p.hidesOnDeactivate = NO;
        p.level = NSStatusWindowLevel;
        p.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorIgnoresCycle | NSWindowCollectionBehaviorFullScreenAuxiliary;
        w = p;
    } else {
        NSWindowStyleMask mask = NSWindowStyleMaskTitled | NSWindowStyleMaskResizable |
            NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
        if (overlay) mask |= NSWindowStyleMaskFullSizeContentView;
        w = [[NSWindow alloc] initWithContentRect:r styleMask:mask backing:NSBackingStoreBuffered defer:NO];
        if (overlay) {
            w.titleVisibility = NSWindowTitleHidden;
            w.titlebarAppearsTransparent = YES;
        }
    }
    w.releasedWhenClosed = NO;
    w.title = @(title);
    w.hasShadow = YES;
    w.contentMinSize = NSMakeSize(minWidth, minHeight);
    if (transparent) {
        w.opaque = NO;
        w.backgroundColor = NSColor.clearColor;
    }
    [w center];
    observe(w, label, NO);
    return (__bridge_retained void *)w;
}

void otto_release(void *ptr, bool primary) {
    NSWindow *w = CFBridgingRelease(ptr);
    if (dragStart.window == w) dragStart = nil;
    objc_setAssociatedObject(w, &observerKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    if (primary) [w orderOut:nil];
    else [w close];
}
void *otto_content(void *ptr) { return (__bridge void *)((__bridge NSWindow *)ptr).contentView; }
void otto_autosize(void *view, bool fill) {
    NSView *v = (__bridge NSView *)view;
    v.autoresizingMask = fill ? NSViewWidthSizable | NSViewHeightSizable : NSViewMinYMargin;
    if (fill) v.frame = v.superview.bounds;
}
void otto_detach(void *view) { [(__bridge NSView *)view removeFromSuperview]; }
void otto_attach(void *parent, void *child) {
    NSView *target = (__bridge NSView *)parent;
    NSView *view = (__bridge NSView *)child;
    BOOL first = target.subviews.count == 0;
    [target addSubview:view];
    // A fresh NSWindow otherwise tabs into WebKit's first editable field
    // when activated. This moves the caret and scrolls a live pane to it.
    if (first) {
        target.window.initialFirstResponder = view;
        [target.window makeFirstResponder:view];
    }
}
void otto_badge(long n) { NSApp.dockTile.badgeLabel = n > 0 ? @(n).stringValue : nil; }
void otto_quit(void) { [NSApp terminate:nil]; }
void otto_show(void *ptr) { [(__bridge NSWindow *)ptr orderFront:nil]; }
void otto_hide(void *ptr) { [(__bridge NSWindow *)ptr orderOut:nil]; }
void otto_focus(void *ptr) {
    NSWindow *w = (__bridge NSWindow *)ptr;
    [NSApp activateIgnoringOtherApps:YES];
    [w makeKeyAndOrderFront:nil];
}
void otto_unminimize(void *ptr) { [(__bridge NSWindow *)ptr deminiaturize:nil]; }
void otto_zoom(void *ptr) { [(__bridge NSWindow *)ptr zoom:nil]; }
void otto_full(void *ptr) { [(__bridge NSWindow *)ptr toggleFullScreen:nil]; }
void otto_top(void *ptr, bool top) {
    ((__bridge NSWindow *)ptr).level = top ? NSFloatingWindowLevel : NSNormalWindowLevel;
}
void otto_drag(void *ptr) {
    NSWindow *w = (__bridge NSWindow *)ptr;
    NSEvent *event = dragStart;
    if (event.window != w || !(NSEvent.pressedMouseButtons & 1)) return;
    dragStart = nil;
    [w performWindowDragWithEvent:event];
}
void otto_position(void *ptr, double x, double y) {
    [(__bridge NSWindow *)ptr setFrameTopLeftPoint:NSMakePoint(x, desktopHeight()-y)];
}
void otto_size(void *ptr, double width, double height) {
    NSWindow *w = (__bridge NSWindow *)ptr;
    NSRect before = w.frame;
    [w setContentSize:NSMakeSize(width,height)];
    [w setFrameTopLeftPoint:NSMakePoint(before.origin.x, NSMaxY(before))];
}
void otto_min_size(void *ptr, double width, double height) {
    ((__bridge NSWindow *)ptr).contentMinSize = NSMakeSize(width, height);
}
WindowState otto_state(void *ptr) {
    NSWindow *w = (__bridge NSWindow *)ptr;
    NSRect content = [w convertRectToScreen:[w.contentView convertRect:w.contentView.bounds toView:nil]];
    return (WindowState){topDown(w.frame), topDown(content), w.backingScaleFactor,
        (int)[NSScreen.screens indexOfObject:w.screen], w.isKeyWindow, w.isVisible,
        w.isZoomed, !!(w.styleMask & NSWindowStyleMaskFullScreen), w.level > NSNormalWindowLevel,
        w.isMiniaturized};
}
int otto_screens(Screen *items, int limit) {
    NSArray<NSScreen *> *screens = NSScreen.screens;
    for (int i = 0; i < limit && i < (int)screens.count; i++) {
        NSScreen *s = screens[i];
        items[i] = (Screen){topDown(s.frame),topDown(s.visibleFrame),s.backingScaleFactor};
    }
    return (int)screens.count;
}
Frame otto_cursor(void) {
    NSPoint p = NSEvent.mouseLocation;
    // Keep global positions in points. Projecting them with each screen's
    // own scale makes neighboring Retina and non-Retina displays overlap.
    return (Frame){p.x, desktopHeight() - p.y, 0, 0};
}

// Otto may be active while a different agent is waiting. The UI chooses
// which notices warrant a banner, including the preview privacy preference.
// macOS otherwise suppresses delivery in the foreground.
@interface OttoNotificationDelegate : NSObject <UNUserNotificationCenterDelegate>
+ (instancetype)sharedDelegate;
@end
@implementation OttoNotificationDelegate
+ (instancetype)sharedDelegate {
    // UNUserNotificationCenter holds only a weak delegate reference.
    static OttoNotificationDelegate *delegate;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ delegate = [OttoNotificationDelegate new]; });
    return delegate;
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))complete {
    complete(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList |
             UNNotificationPresentationOptionSound);
}
@end

void otto_notify(uint64_t id, int command, const char *title, const char *body) {
    if (!NSBundle.mainBundle.bundleIdentifier) { otto_notification_result(id, -1); return; }
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    center.delegate = OttoNotificationDelegate.sharedDelegate;
    if (command == 0) {
        [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *s) {
            otto_notification_result(id, s.authorizationStatus == UNAuthorizationStatusAuthorized);
        }];
    } else if (command == 1) {
        [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
            completionHandler:^(BOOL granted, NSError *error) { otto_notification_result(id, error ? -1 : granted); }];
    } else {
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = @(title);
        content.body = @(body);
        content.sound = UNNotificationSound.defaultSound;
        UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString
            content:content trigger:nil];
        [center addNotificationRequest:request withCompletionHandler:^(NSError *error) {
            otto_notification_result(id, error ? -1 : 1);
        }];
    }
}
// Rune sizes every direct child to fill a NativeView. Use a single container
// so positioned browser tabs and detachable panes keep their own bounds.
void *otto_workspace(void *ptr) {
    NSView *parent = (__bridge NSView *)ptr;
    // This workspace occupies the entire Rune surface. A restored or hidden
    // window can change size while Metal presentation is paused. Allow AppKit
    // to resize the full-size slot and its clip in that interval, without
    // waiting for another frame or overriding any inset native-view layout.
    NSView *clip = parent.superview;
    if (clip.superview && NSEqualRects(parent.frame, clip.bounds) &&
        NSEqualRects(clip.frame, clip.superview.bounds)) {
        clip.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        parent.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    }
    NSView *content = [[NSView alloc] initWithFrame:parent.bounds];
    content.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [parent addSubview:content];
    return (__bridge void *)content;
}

void otto_minimize(void *ptr) { [(__bridge NSWindow *)ptr miniaturize:nil]; }

// Wry gives its navigation callback only a URL. Apply the strict Otto
// document rule to top-level requests while letting WebKit enforce the
// bundled frame-src policy for embedded plugins and file previews. The
// delegate remains Wry's for redirects, downloads, loads and trust checks.
@interface OttoFramePolicy : NSObject <WKNavigationDelegate>
@property(weak) id<WKNavigationDelegate> downstream;
@end
@implementation OttoFramePolicy
- (BOOL)respondsToSelector:(SEL)sel {
    return [super respondsToSelector:sel] || [self.downstream respondsToSelector:sel];
}
- (id)forwardingTargetForSelector:(SEL)sel {
    id delegate = self.downstream;
    return [delegate respondsToSelector:sel] ? delegate : [super forwardingTargetForSelector:sel];
}
- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action
    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    if (action.targetFrame && !action.targetFrame.mainFrame) {
        NSString *scheme = action.request.URL.scheme.lowercaseString;
        BOOL allowed = scheme && [@[@"about", @"data", @"blob", @"http", @"https", @"otto-preview", @"tauri"] containsObject:scheme];
        decide(allowed && !action.shouldPerformDownload ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
        return;
    }
    id<WKNavigationDelegate> delegate = self.downstream;
    if (delegate) [delegate webView:webView decidePolicyForNavigationAction:action decisionHandler:decide];
    else decide(WKNavigationActionPolicyCancel);
}
@end

static char framePolicyKey;
void otto_local_frames(void *ptr) {
    WKWebView *view = (__bridge WKWebView *)ptr;
    OttoFramePolicy *policy = [OttoFramePolicy new];
    policy.downstream = view.navigationDelegate;
    objc_setAssociatedObject(view, &framePolicyKey, policy, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.navigationDelegate = policy;
}

// A paired (remote) Otto window saves downloads from its daemon's origin
// (downloads.rs). A data: URL carries no origin, so it is accepted only when
// the daemon's own top-level document starts it — never from a frame inside
// it. Everything else stays Wry's (forwarded unchanged).
static BOOL otto_is_data(NSURL *url) {
    return [url.scheme.lowercaseString isEqualToString:@"data"];
}
@interface OttoRemoteDownloads : NSObject <WKNavigationDelegate>
@property(weak) id<WKNavigationDelegate> downstream;
@end
@implementation OttoRemoteDownloads
- (BOOL)respondsToSelector:(SEL)sel {
    return [super respondsToSelector:sel] || [self.downstream respondsToSelector:sel];
}
- (id)forwardingTargetForSelector:(SEL)sel {
    id delegate = self.downstream;
    return [delegate respondsToSelector:sel] ? delegate : [super forwardingTargetForSelector:sel];
}
- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action
    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    BOOL fromTop = action.sourceFrame.mainFrame && (!action.targetFrame || action.targetFrame.mainFrame);
    if (otto_is_data(action.request.URL) && action.shouldPerformDownload && !fromTop) {
        decide(WKNavigationActionPolicyCancel);
        return;
    }
    id<WKNavigationDelegate> delegate = self.downstream;
    if (delegate) [delegate webView:webView decidePolicyForNavigationAction:action decisionHandler:decide];
    else decide(WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)webView decidePolicyForNavigationResponse:(WKNavigationResponse *)response
    decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    if (!response.forMainFrame && otto_is_data(response.response.URL) && !response.canShowMIMEType) {
        decide(WKNavigationResponsePolicyCancel);
        return;
    }
    id<WKNavigationDelegate> delegate = self.downstream;
    if ([delegate respondsToSelector:_cmd]) [delegate webView:webView decidePolicyForNavigationResponse:response decisionHandler:decide];
    else decide(WKNavigationResponsePolicyAllow);
}
@end

static char remoteDownloadsKey;
void otto_remote_downloads(void *ptr) {
    WKWebView *view = (__bridge WKWebView *)ptr;
    OttoRemoteDownloads *policy = [OttoRemoteDownloads new];
    policy.downstream = view.navigationDelegate;
    objc_setAssociatedObject(view, &remoteDownloadsKey, policy, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.navigationDelegate = policy;
}
