// Everything the in-app browser needs from WebKit that Wry has no hook for:
// sign-in pop-ups with their opener, page dialogs, HTTP sign-in, certificate
// errors, permission prompts, uploads, downloads, find, print, suspension and
// local HTML files. One OttoPage wraps Wry's own delegates for one browser
// view and forwards whatever it does not handle, so Wry keeps its load events.
//
// The page never gets a way to call Otto. The only script added runs in an
// isolated content world and reports that a person typed something.
#import <AppKit/AppKit.h>
#import <CommonCrypto/CommonDigest.h>
#import <CoreServices/CoreServices.h>
#import <Security/Security.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

extern void otto_browser_event(const char *label, const char *json);
extern void otto_browser_reply(void *context, const char *json, const char *error);
extern void *otto_browser_adopt(const char *label, void *configuration, const char *from);
extern void otto_browser_address(const char *label, const char *url);
extern char *otto_browser_download_path(const char *suggested);
extern void otto_browser_download_ended(const char *path);
extern void otto_browser_downloaded(const char *path);

typedef NS_ENUM(int, OttoPageKind) { OttoPageWeb = 0, OttoPageFile = 1, OttoPagePopup = 2 };

static NSString *const TypedHandler = @"ottoTyped";
static const NSUInteger MaxActiveDownloads = 20;
static const NSUInteger MaxPopups = 8;
static const NSUInteger MaxSaved = 60;
static const NSUInteger MaxIconBytes = 100 * 1024;
static const int64_t SuspendAnswerSeconds = 3;
static char pageKey;

@class OttoPage;
static OttoPage *otto_page(WKWebView *view) { return view ? objc_getAssociatedObject(view, &pageKey) : nil; }

// The document a view shows, and never the one it is on its way to:
// WKWebView.URL changes as soon as a page asks for another address, before
// anything of it arrives. This is what Safari's own address field reads.
@interface WKWebView (OttoCommitted)
@property(nonatomic, readonly) NSURL *_committedURL;
@end

// A script can put half a surrogate pair into a title. That has no UTF-8, and
// one such string would lose the whole event.
static NSString *otto_text(NSString *text) {
    NSMutableString *clean = nil;
    CFIndex length = (CFIndex)text.length;
    CFStringInlineBuffer buffer;
    CFStringInitInlineBuffer((__bridge CFStringRef)text, &buffer, CFRangeMake(0, length));
    for (CFIndex i = 0; i < length; i++) {
        unichar c = CFStringGetCharacterFromInlineBuffer(&buffer, i);
        if (CFStringIsSurrogateHighCharacter(c) && i + 1 < length && CFStringIsSurrogateLowCharacter(CFStringGetCharacterFromInlineBuffer(&buffer, i + 1))) i++;
        else if (CFStringIsSurrogateHighCharacter(c) || CFStringIsSurrogateLowCharacter(c)) {
            clean = clean ?: [text mutableCopy];
            [clean replaceCharactersInRange:NSMakeRange((NSUInteger)i, 1) withString:@"\uFFFD"];
        }
    }
    return clean ?: text;
}
static id otto_clean(id value) {
    if ([value isKindOfClass:NSString.class]) return otto_text(value);
    if (![value isKindOfClass:NSDictionary.class]) return value;
    NSMutableDictionary *clean = [NSMutableDictionary new];
    [value enumerateKeysAndObjectsUsingBlock:^(id key, id each, __unused BOOL *stop) { clean[key] = otto_clean(each); }];
    return clean;
}
static NSString *otto_json(id value) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:otto_clean(value) options:NSJSONWritingFragmentsAllowed error:nil];
    return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"null";
}
static void otto_emit(NSString *label, NSDictionary *event) {
    otto_browser_event(label.UTF8String, otto_json(event).UTF8String);
}
static void otto_answer(void *context, id value, NSString *error) {
    otto_browser_reply(context, error ? NULL : otto_json(value ?: NSNull.null).UTF8String, error.UTF8String);
}
static NSString *otto_scheme(NSURL *url) { return url.scheme.lowercaseString ?: @""; }
static BOOL otto_web(NSURL *url) {
    NSString *scheme = otto_scheme(url);
    return [scheme isEqual:@"http"] || [scheme isEqual:@"https"];
}
static BOOL otto_blank(NSURL *url) {
    return !url.absoluteString.length || [url.absoluteString isEqual:@"about:blank"];
}
// The address without `user:password@`: that part names no site, only who wants
// to look like one, and a real password belongs on no screen and no disk.
static NSURL *otto_bare(NSURL *url) {
    if (!url.user && !url.password) return url;
    NSURLComponents *parts = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:YES];
    parts.user = parts.password = nil;
    return parts.URL ?: [NSURL URLWithString:@"about:blank"];
}
static NSString *otto_address(NSURL *url) { return otto_bare(url).absoluteString ?: @""; }
// Text a page or a file name chose, on one line: a line break, or a character
// that turns the direction, could pass for words of Otto's own.
static NSString *otto_line(NSString *text) {
    if (!text.length) return text ?: @"";
    static NSRegularExpression *breaks, *turns;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        breaks = [NSRegularExpression regularExpressionWithPattern:@"[\\p{Cc}\\u2028\\u2029]+" options:0 error:nil];
        turns = [NSRegularExpression regularExpressionWithPattern:@"[\\u202A-\\u202E\\u2066-\\u2069]" options:0 error:nil];
    });
    text = [breaks stringByReplacingMatchesInString:text options:0 range:NSMakeRange(0, text.length) withTemplate:@" "];
    return [turns stringByReplacingMatchesInString:text options:0 range:NSMakeRange(0, text.length) withTemplate:@""];
}
static NSString *otto_host(NSURL *url) {
    if (!url.host.length) return otto_blank(url) ? @"A blank page" : @"This page";
    BOOL usual = !url.port || ([otto_scheme(url) isEqual:@"https"] ? url.port.intValue == 443 : url.port.intValue == 80);
    return usual ? url.host : [NSString stringWithFormat:@"%@:%@", url.host, url.port];
}
// An address as a person reads it: what stands before the host, the host, and
// the rest as it is encoded, so that nothing in it can start a new line.
static void otto_split(NSURL *url, NSString **lead, NSString **host, NSString **rest) {
    NSString *before = @"";
    if ([otto_scheme(url) isEqual:@"blob"]) {
        url = [NSURL URLWithString:[url.absoluteString substringFromIndex:5]];
        before = @"blob:";
    }
    if (!otto_web(url)) { *lead = @""; *host = @""; *rest = nil; return; }
    NSURLComponents *parts = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:YES];
    *lead = [NSString stringWithFormat:@"%@%@://", before, otto_scheme(url)];
    *host = otto_host(url);
    *rest = parts.percentEncodedPath ?: @"";
}
static NSString *otto_origin(WKSecurityOrigin *origin) {
    if (!origin.host.length) return @"This page";
    return origin.port ? [NSString stringWithFormat:@"%@:%ld", origin.host, (long)origin.port] : origin.host;
}
static NSString *otto_real(NSString *path) {
    char buffer[PATH_MAX];
    return path.length && realpath(path.fileSystemRepresentation, buffer) ? @(buffer) : nil;
}
static NSString *otto_clip(NSString *text, NSUInteger limit) {
    if (text.length <= limit) return text ?: @"";
    NSRange whole = [text rangeOfComposedCharacterSequencesForRange:NSMakeRange(0, limit)];
    return [[text substringWithRange:whole] stringByAppendingString:@"…"];
}

#pragma mark - Certificates

// "Continue anyway" holds for one host, one port and that exact certificate,
// in memory, until Otto quits.
static NSMutableDictionary<NSString *, NSString *> *otto_exceptions(void) {
    static NSMutableDictionary *all;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ all = [NSMutableDictionary new]; });
    return all;
}
static NSString *otto_fingerprint(SecTrustRef trust) {
    NSArray *chain = CFBridgingRelease(SecTrustCopyCertificateChain(trust));
    if (!chain.count) return nil;
    NSData *der = CFBridgingRelease(SecCertificateCopyData((__bridge SecCertificateRef)chain[0]));
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(der.bytes, (CC_LONG)der.length, digest);
    NSMutableString *hex = [NSMutableString new];
    for (int i = 0; i < CC_SHA256_DIGEST_LENGTH; i++) [hex appendFormat:@"%02x", digest[i]];
    return hex;
}
typedef void (^OttoChallenge)(NSURLSessionAuthChallengeDisposition, NSURLCredential *);
static void otto_trust(NSURLProtectionSpace *space, void (^refused)(NSString *key, NSString *print, NSString *why), OttoChallenge done) {
    SecTrustRef trust = space.serverTrust;
    if (!trust) { done(NSURLSessionAuthChallengePerformDefaultHandling, nil); return; }
    CFRetain(trust);
    NSString *key = [NSString stringWithFormat:@"%@:%ld", space.host.lowercaseString, (long)space.port];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        CFErrorRef raw = NULL;
        BOOL good = SecTrustEvaluateWithError(trust, &raw);
        NSError *error = CFBridgingRelease(raw);
        NSString *print = good ? nil : otto_fingerprint(trust);
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!good && print && [otto_exceptions()[key] isEqual:print]) {
                done(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
            } else {
                if (!good && print && refused) refused(key, print, error.localizedDescription ?: @"");
                done(NSURLSessionAuthChallengePerformDefaultHandling, nil);
            }
            CFRelease(trust);
        });
    });
}

#pragma mark - Downloads

@interface OttoDownload : NSObject
@property(copy) NSString *key, *label, *name, *path, *address;
@property WKDownload *download;
@property BOOL cancelled, foreign;
@end
@implementation OttoDownload
@end

// Outlives the tab that started a download: closing the tab does not lose it.
@interface OttoDownloads : NSObject <WKDownloadDelegate>
@property NSMutableArray<OttoDownload *> *active;
@property NSMutableDictionary<NSString *, NSString *> *saved;
@property NSTimer *timer;
@end
@implementation OttoDownloads
+ (instancetype)shared {
    static OttoDownloads *one;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        one = [self new];
        one.active = [NSMutableArray new];
        one.saved = [NSMutableDictionary new];
    });
    return one;
}
- (OttoDownload *)find:(WKDownload *)download {
    for (OttoDownload *item in self.active) if (item.download == download) return item;
    return nil;
}
- (BOOL)busy:(NSString *)label {
    for (OttoDownload *item in self.active) if ([item.label isEqual:label]) return YES;
    return NO;
}
- (void)adopt:(WKDownload *)download label:(NSString *)label {
    if (self.active.count >= MaxActiveDownloads) {
        [download cancel:nil];
        otto_emit(label, @{@"kind": @"download", @"state": @"failed", @"id": NSUUID.UUID.UUIDString,
            @"name": otto_line(download.originalRequest.URL.lastPathComponent) ?: @"download",
            @"detail": @"Too many downloads are running. Wait for one to finish."});
        return;
    }
    OttoDownload *item = [OttoDownload new];
    item.key = NSUUID.UUID.UUIDString;
    item.label = label;
    item.address = otto_host(download.originalRequest.URL);
    item.download = download;
    [self.active addObject:item];
    download.delegate = self;
}
- (void)report:(OttoDownload *)item state:(NSString *)state detail:(NSString *)detail {
    NSProgress *progress = item.download.progress;
    otto_emit(item.label, @{@"kind": @"download", @"id": item.key, @"state": state,
        @"name": item.name ?: @"download", @"from": item.address ?: @"",
        @"received": @(MAX(0, progress.completedUnitCount)), @"total": @(MAX(0, progress.totalUnitCount)),
        @"detail": detail ?: @""});
}
- (void)tick {
    for (OttoDownload *item in self.active) if (item.path) [self report:item state:@"active" detail:nil];
}
- (void)finish:(OttoDownload *)item {
    [self.active removeObject:item];
    if (item.path) otto_browser_download_ended(item.path.fileSystemRepresentation);
    if (!self.active.count) { [self.timer invalidate]; self.timer = nil; }
}
- (void)download:(WKDownload *)download decideDestinationUsingResponse:(NSURLResponse *)response
    suggestedFilename:(NSString *)suggested completionHandler:(void (^)(NSURL *))done {
    OttoDownload *item = [self find:download];
    char *path = item && !item.cancelled ? otto_browser_download_path(suggested.UTF8String) : NULL;
    if (!path) {
        done(nil);
        if (item) { [self report:item state:@"failed" detail:@"There is no Downloads folder to save to."]; [self finish:item]; }
        return;
    }
    item.path = @(path);
    free(path);
    item.name = otto_line(item.path.lastPathComponent);
    [self report:item state:@"active" detail:nil];
    if (!self.timer) {
        __weak OttoDownloads *weak = self;
        self.timer = [NSTimer scheduledTimerWithTimeInterval:0.5 repeats:YES block:^(__unused NSTimer *t) { [weak tick]; }];
    }
    done([NSURL fileURLWithPath:item.path]);
}
- (void)downloadDidFinish:(WKDownload *)download {
    OttoDownload *item = [self find:download];
    if (!item) return;
    otto_browser_downloaded(item.path.fileSystemRepresentation);
    if (self.saved.count >= 200) [self.saved removeAllObjects];
    self.saved[item.key] = item.path;
    [self report:item state:@"done" detail:nil];
    [self finish:item];
}
- (void)download:(WKDownload *)download didFailWithError:(NSError *)error resumeData:(NSData *)resume {
    OttoDownload *item = [self find:download];
    // Something else took the name first: that file is not this download's.
    if ([error.domain isEqual:NSURLErrorDomain] && error.code == NSURLErrorCannotCreateFile) item.foreign = YES;
    [self failed:item detail:error.localizedDescription];
}
- (void)failed:(OttoDownload *)item detail:(NSString *)detail {
    if (!item) return;
    // The name was unused, on disk and among running downloads, when this one
    // took it, so what is there is its own partial file.
    if (item.path && !item.foreign) [NSFileManager.defaultManager removeItemAtPath:item.path error:nil];
    [self report:item state:item.cancelled ? @"cancelled" : @"failed" detail:item.cancelled ? nil : detail];
    [self finish:item];
}
- (void)download:(WKDownload *)download didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
    completionHandler:(OttoChallenge)done {
    if ([challenge.protectionSpace.authenticationMethod isEqual:NSURLAuthenticationMethodServerTrust]) {
        otto_trust(challenge.protectionSpace, nil, done);
    } else {
        done(NSURLSessionAuthChallengePerformDefaultHandling, nil);
    }
}
- (BOOL)cancel:(NSString *)key {
    for (OttoDownload *item in self.active.copy) {
        if (![item.key isEqual:key]) continue;
        item.cancelled = YES;
        __weak OttoDownloads *weak = self;
        [item.download cancel:^(__unused NSData *resume) { [weak failed:item detail:nil]; }];
        return YES;
    }
    return NO;
}
@end

#pragma mark - Icons

// Icons are fetched without the page's cookies, capped, and handed over as
// bytes. Only a sandboxed web process ever decodes them.
@interface OttoIcon : NSObject <NSURLSessionDataDelegate>
@property NSMutableData *data;
@property(copy) NSString *type;
@property(copy) void (^done)(NSString *);
@end
@implementation OttoIcon
+ (NSString *)encode:(NSData *)data type:(NSString *)type {
    type = [type componentsSeparatedByString:@";"].firstObject.lowercaseString;
    if (!data.length || data.length > MaxIconBytes) return nil;
    if (![type hasPrefix:@"image/"]) {
        // Many servers send favicon.ico with a generic type.
        const unsigned char *b = data.bytes;
        if (data.length > 4 && b[0] == 0 && b[1] == 0 && b[2] == 1 && b[3] == 0) type = @"image/x-icon";
        else return nil;
    }
    NSCharacterSet *odd = [NSCharacterSet characterSetWithCharactersInString:@"abcdefghijklmnopqrstuvwxyz0123456789/.+-"].invertedSet;
    if ([type rangeOfCharacterFromSet:odd].location != NSNotFound) return nil;
    return [NSString stringWithFormat:@"data:%@;base64,%@", type, [data base64EncodedStringWithOptions:0]];
}
+ (void)fetch:(NSURL *)url agent:(NSString *)agent done:(void (^)(NSString *))done {
    if (!otto_web(url)) { done(nil); return; }
    NSURLSessionConfiguration *config = NSURLSessionConfiguration.ephemeralSessionConfiguration;
    config.timeoutIntervalForResource = 15;
    config.HTTPShouldSetCookies = NO;
    config.HTTPCookieAcceptPolicy = NSHTTPCookieAcceptPolicyNever;
    if (agent) config.HTTPAdditionalHeaders = @{@"User-Agent": agent};
    OttoIcon *icon = [OttoIcon new];
    icon.data = [NSMutableData new];
    icon.done = done;
    NSURLSession *session = [NSURLSession sessionWithConfiguration:config delegate:icon delegateQueue:NSOperationQueue.mainQueue];
    [[session dataTaskWithURL:url] resume];
    [session finishTasksAndInvalidate];
}
- (void)URLSession:(NSURLSession *)session dataTask:(NSURLSessionDataTask *)task didReceiveResponse:(NSURLResponse *)response
    completionHandler:(void (^)(NSURLSessionResponseDisposition))decide {
    NSInteger status = [response isKindOfClass:NSHTTPURLResponse.class] ? ((NSHTTPURLResponse *)response).statusCode : 200;
    self.type = response.MIMEType;
    BOOL ok = status == 200 && response.expectedContentLength <= (long long)MaxIconBytes;
    decide(ok ? NSURLSessionResponseAllow : NSURLSessionResponseCancel);
}
- (void)URLSession:(NSURLSession *)session dataTask:(NSURLSessionDataTask *)task didReceiveData:(NSData *)data {
    [self.data appendData:data];
    if (self.data.length > MaxIconBytes) [task cancel];
}
- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task didCompleteWithError:(NSError *)error {
    self.done(error ? nil : [OttoIcon encode:self.data type:self.type]);
}
@end

#pragma mark - One page

// A question for the person, shown as a sheet. It always gets one answer:
// WebKit raises an exception for a dialog that is dropped unanswered.
@interface OttoQuestion : NSObject
@property NSAlert *alert;
@property(copy) void (^done)(NSAlert *, NSModalResponse);
@property BOOL shown;
@end
@implementation OttoQuestion
- (void)settle:(NSModalResponse)response {
    void (^done)(NSAlert *, NSModalResponse) = self.done;
    self.done = nil;
    if (done) done(self.alert, response);
}
@end

@interface OttoPage : NSObject <WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler, NSWindowDelegate>
@property(weak) id<WKNavigationDelegate> navigation;
@property(weak) id<WKUIDelegate> interface;
@property(weak) WKWebView *view;
@property(copy) NSString *label;
@property OttoPageKind kind;
// The tab strip asked for page events. The older side panel does not.
@property BOOL tabs, isPrivate, live, provisional, typedInFrame, muted, reported, missing;
@property NSUInteger dialogs;
@property(copy) NSString *file, *folder;
// The address of the document on screen (see `settle`), and for a window a
// page opened, who opened it.
@property NSURL *committed;
@property(copy) NSString *from;
@property BOOL landed;
@property NSMutableArray<OttoQuestion *> *questions;
@property NSDictionary *untrusted;
@property NSURL *failed;
@property NSDate *crashed;
@property FSEventStreamRef stream;
@property(weak) OttoPage *opener;
// Pop-up windows only.
@property NSWindow *window;
@property NSTextField *lead, *address, *rest;
@property NSImageView *lock;
@end

static NSMutableSet<OttoPage *> *otto_popups(void) {
    static NSMutableSet *all;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ all = [NSMutableSet new]; });
    return all;
}
static NSHashTable<OttoPage *> *otto_pages(void) {
    static NSHashTable *all;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ all = [NSHashTable weakObjectsHashTable]; });
    return all;
}
static NSMutableDictionary<NSString *, id> *otto_saved(void) {
    static NSMutableDictionary *all;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ all = [NSMutableDictionary new]; });
    return all;
}
static NSArray<NSString *> *otto_observed(void) {
    return @[@"title", @"loading", @"estimatedProgress", @"canGoBack", @"canGoForward", @"URL", @"hasOnlySecureContent"];
}
static WKContentWorld *otto_world(void) { return [WKContentWorld worldWithName:@"otto-browser"]; }

// Remembers what a person typed, and answers whether it could be lost. The
// value alone cannot tell: frameworks copy it into the attribute, and editors
// take it out of the field. In doubt the answer is yes.
static NSString *const TypedScript = @"(() => {"
    "const fields = new Map();" // field -> whether its form was sent since
    "let held = false;"
    "const plain = (el) => typeof el.value === 'string';"
    "const controls = (el) => el.tagName === 'BUTTON' || (el.tagName === 'INPUT' && ['checkbox','radio','range','color','button','submit','reset'].includes(el.type));"
    "const filled = (el) => plain(el) ? el.value !== '' || el.value !== (el.defaultValue ?? '') : el.textContent.trim() !== '' || !!el.querySelector('img,video,audio,canvas,object');"
    "globalThis.ottoTyped = () => held || document.contentType === 'application/pdf' || [...fields].some(([el, sent]) => filled(el) && (el.isConnected || !sent));"
    "const hold = () => { held = true; fields.clear(); };"
    "const tell = () => { if (window !== top) window.webkit.messageHandlers.ottoTyped.postMessage(1); };"
    "addEventListener('input', (event) => {"
    "  if (!event.isTrusted) return;"
    "  const el = event.composedPath()[0];"
    "  if (!el || (el.tagName === 'INPUT' && controls(el))) return;"
    "  tell();"
    // A closed shadow tree shows only its host.
    "  if (!plain(el) && !el.isContentEditable) return hold();"
    "  fields.set(el, false);"
    "  if (fields.size > 500) return hold();"
    // The page's own handlers have run by then. Text that is gone went
    // somewhere this script cannot see.
    "  if ((event.inputType || '').startsWith('insert')) setTimeout(() => { if (!filled(el)) hold(); });"
    "}, true);"
    // The same for an editor that never lets a key reach its field, and for one
    // without a field, as a page that draws its text has. There every character
    // counts but a space the page leaves alone, which scrolls or presses.
    "addEventListener('keydown', (event) => {"
    "  if (!event.isTrusted || event.key.length !== 1 || event.metaKey || event.ctrlKey) return;"
    "  const el = event.composedPath()[0];"
    "  const field = !!el && ((plain(el) && !controls(el) && !el.readOnly) || el.isContentEditable);"
    "  if (!field && event.key !== ' ') { tell(); return hold(); }"
    "  setTimeout(() => { if (event.defaultPrevented) { tell(); hold(); } });"
    "}, true);"
    "addEventListener('submit', (event) => { for (const el of fields.keys()) if (el.form === event.target || event.target.contains(el)) fields.set(el, true); }, true);"
    "})();";

@implementation OttoPage
- (BOOL)respondsToSelector:(SEL)sel {
    return [super respondsToSelector:sel] || [self.navigation respondsToSelector:sel] || [self.interface respondsToSelector:sel];
}
- (id)forwardingTargetForSelector:(SEL)sel {
    if ([self.navigation respondsToSelector:sel]) return self.navigation;
    if ([self.interface respondsToSelector:sel]) return self.interface;
    return [super forwardingTargetForSelector:sel];
}

- (void)attach:(WKWebView *)view {
    self.view = view;
    self.live = YES;
    self.questions = [NSMutableArray new];
    [otto_pages() addObject:self];
    self.navigation = view.navigationDelegate;
    self.interface = view.UIDelegate;
    WKPreferences *preferences = view.configuration.preferences;
    // Otherwise any page may open windows without a click.
    preferences.javaScriptCanOpenWindowsAutomatically = NO;
    view.allowsBackForwardNavigationGestures = YES;
    view.allowsMagnification = YES;
    WKUserContentController *controller = view.configuration.userContentController;
    if (!objc_getAssociatedObject(controller, &pageKey)) {
        // A pop-up shares its opener's controller, so this is added once.
        objc_setAssociatedObject(controller, &pageKey, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        [controller addUserScript:[[WKUserScript alloc] initWithSource:TypedScript
            injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:NO inContentWorld:otto_world()]];
        [controller addScriptMessageHandler:(id<WKScriptMessageHandler>)OttoPage.class contentWorld:otto_world() name:TypedHandler];
    }
    for (NSString *key in otto_observed()) [view addObserver:self forKeyPath:key options:0 context:&pageKey];
    objc_setAssociatedObject(view, &pageKey, self, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.navigationDelegate = self;
    view.UIDelegate = self;
}
- (void)detach {
    if (!self.live) return;
    self.live = NO;
    WKWebView *view = self.view;
    for (NSString *key in otto_observed()) [view removeObserver:self forKeyPath:key context:&pageKey];
    [self unwatch];
    for (OttoQuestion *question in self.questions.copy) {
        NSWindow *sheet = question.shown ? question.alert.window : nil;
        [question settle:NSModalResponseAbort];
        if (sheet.sheetParent) [sheet.sheetParent endSheet:sheet returnCode:NSModalResponseAbort];
    }
    [self.questions removeAllObjects];
    view.navigationDelegate = nil;
    view.UIDelegate = nil;
    objc_setAssociatedObject(view, &pageKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}
// The class itself receives the message: a controller retains its handler,
// and a page must not be kept alive by it.
+ (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    if (!message.frameInfo.mainFrame) otto_page(message.webView).typedInFrame = YES;
}
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {}

- (void)send:(NSDictionary *)event {
    if (self.live) otto_emit(self.label, event);
}
- (void)tell:(NSDictionary *)event {
    if (self.live && self.tabs && self.kind != OttoPagePopup) otto_emit(self.label, event);
}

#pragma mark State

- (void)observeValueForKeyPath:(NSString *)key ofObject:(id)object change:(NSDictionary *)change context:(void *)context {
    if (context != &pageKey) { [super observeValueForKeyPath:key ofObject:object change:change context:context]; return; }
    // A step inside the document (pushState) has no navigation callback.
    [self settle];
    [self report];
}
// The only place that says which address this view shows.
- (void)settle {
    WKWebView *view = self.view;
    if (![view respondsToSelector:@selector(_committedURL)]) return; // didCommit alone sets it
    [self at:view._committedURL];
}
- (void)at:(NSURL *)url {
    url = otto_bare(url);
    if (!url.absoluteString.length || [url isEqual:self.committed]) return;
    self.committed = url;
    [self record];
}
// Otto's own record of this tab's address follows.
- (void)record {
    if (self.live && self.kind == OttoPageWeb) otto_browser_address(self.label.UTF8String, (self.committed.absoluteString ?: @"about:blank").UTF8String);
}
- (NSString *)security {
    if (self.kind == OttoPageFile) return @"file";
    NSURL *url = self.committed;
    if (!otto_web(url)) return @"none";
    if ([otto_scheme(url) isEqual:@"http"]) return @"insecure";
    NSString *key = [NSString stringWithFormat:@"%@:%ld", url.host.lowercaseString, (long)(url.port ? url.port.integerValue : 443)];
    if (otto_exceptions()[key]) return @"exception";
    return self.view.hasOnlySecureContent ? @"secure" : @"mixed";
}
- (void)report {
    if (self.reported || !self.live) return;
    self.reported = YES;
    dispatch_async(dispatch_get_main_queue(), ^{
        self.reported = NO;
        if (!self.live) return;
        WKWebView *view = self.view;
        if (self.kind == OttoPagePopup) { [self refreshWindow]; return; }
        [self settle];
        // The address is the page that is really shown. An address that is
        // still loading must not stand above another page's content.
        [self tell:@{@"kind": @"state", @"url": self.committed.absoluteString ?: @"", @"from": otto_blank(self.committed) ? self.from ?: @"" : @"",
            @"title": otto_clip(otto_line(view.title), 300), @"loading": @(view.loading),
            @"progress": @(view.estimatedProgress), @"back": @(view.canGoBack), @"forward": @(view.canGoForward),
            @"security": [self security]}];
    });
}
- (void)webView:(WKWebView *)view didStartProvisionalNavigation:(WKNavigation *)navigation {
    self.provisional = YES;
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webView:view didStartProvisionalNavigation:navigation];
}
- (void)webView:(WKWebView *)view didCommitNavigation:(WKNavigation *)navigation {
    self.provisional = NO;
    self.landed = YES;
    if ([view respondsToSelector:@selector(_committedURL)]) [self settle];
    else [self at:view.URL];
    self.typedInFrame = NO;
    self.muted = NO;
    self.dialogs = 0;
    self.failed = nil;
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webView:view didCommitNavigation:navigation];
    [self tell:@{@"kind": @"committed", @"url": self.committed.absoluteString ?: @""}];
    [self report];
}
- (void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)navigation {
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webView:view didFinishNavigation:navigation];
    [self report];
    [self icon];
}
- (void)icon {
    if (!self.tabs || self.kind != OttoPageWeb || !otto_web(self.committed)) return;
    NSURL *page = self.committed;
    NSString *script = @"return [...document.querySelectorAll('link[rel~=icon i]')].slice(0, 12).map(l => ({href: l.href, size: parseInt(l.getAttribute('sizes')) || 0, type: l.type}))";
    __weak OttoPage *weak = self;
    [self.view callAsyncJavaScript:script arguments:nil inFrame:nil inContentWorld:otto_world() completionHandler:^(id found, __unused NSError *error) {
        NSString *best = nil;
        NSInteger score = -1;
        for (NSDictionary *link in [found isKindOfClass:NSArray.class] ? found : @[]) {
            NSInteger size = [link[@"size"] integerValue];
            // Closest to 32 points on a Retina screen, without a huge file.
            NSInteger points = size == 0 ? 20 : size <= 64 ? 40 + size : 90 - MIN(80, size / 16);
            if ([link[@"href"] isKindOfClass:NSString.class] && points > score) { score = points; best = link[@"href"]; }
        }
        NSURL *url = best ? [NSURL URLWithString:best] : [NSURL URLWithString:@"/favicon.ico" relativeToURL:page].absoluteURL;
        void (^report)(NSString *) = ^(NSString *data) {
            OttoPage *me = weak;
            if (data && [me.committed.host isEqual:page.host]) [me tell:@{@"kind": @"icon", @"url": page.absoluteString, @"icon": data}];
        };
        if ([otto_scheme(url) isEqual:@"data"]) {
            // Already inline. A page can only give its own bytes here.
            if (best.length < MaxIconBytes && [best.lowercaseString hasPrefix:@"data:image/"]) report(best);
        } else {
            [OttoIcon fetch:url agent:weak.view.customUserAgent done:report];
        }
    }];
}

#pragma mark Errors

- (NSString *)reason:(NSError *)error {
    if (![error.domain isEqual:NSURLErrorDomain]) return @"other";
    switch (error.code) {
        case NSURLErrorServerCertificateUntrusted: case NSURLErrorServerCertificateHasBadDate:
        case NSURLErrorServerCertificateHasUnknownRoot: case NSURLErrorServerCertificateNotYetValid: return @"certificate";
        case NSURLErrorClientCertificateRejected: case NSURLErrorClientCertificateRequired: return @"client-certificate";
        case NSURLErrorSecureConnectionFailed: return @"tls";
        case NSURLErrorCannotFindHost: case NSURLErrorDNSLookupFailed: return @"dns";
        case NSURLErrorCannotConnectToHost: return @"refused";
        case NSURLErrorNotConnectedToInternet: case NSURLErrorDataNotAllowed: return @"offline";
        case NSURLErrorNetworkConnectionLost: return @"lost";
        case NSURLErrorTimedOut: return @"timeout";
        case NSURLErrorHTTPTooManyRedirects: return @"redirects";
        case NSURLErrorAppTransportSecurityRequiresSecureConnection: return @"insecure";
        case NSURLErrorFileDoesNotExist: case NSURLErrorNoPermissionsToReadFile: return @"file";
        default: return @"other";
    }
}
- (void)webView:(WKWebView *)view didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    self.provisional = NO;
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webView:view didFailProvisionalNavigation:navigation withError:error];
    [self report];
    BOOL cancelled = [error.domain isEqual:NSURLErrorDomain] && error.code == NSURLErrorCancelled;
    // 102: turned into a download, without content, or refused here. 204:
    // shown by a plug-in.
    if (cancelled || ([error.domain isEqual:@"WebKitErrorDomain"] && (error.code == 102 || error.code == 204))) {
        if (view.loading) return;
        // Stopped before the first page came: there is none to go back to.
        if (cancelled && self.kind == OttoPageWeb && !self.landed && !self.from) {
            NSURL *url = error.userInfo[NSURLErrorFailingURLErrorKey];
            [self tell:@{@"kind": @"error", @"reason": @"stopped", @"url": otto_address(url), @"host": otto_host(url), @"detail": @"", @"proceed": @NO}];
        } else {
            [self stayed];
        }
        return;
    }
    if (self.kind == OttoPageFile && self.committed && ![error.domain isEqual:NSURLErrorDomain]) {
        // WebKit refused a step out of the folder. The page is still there.
        [self tell:@{@"kind": @"outside", @"path": @""}];
        return;
    }
    NSURL *url = error.userInfo[NSURLErrorFailingURLErrorKey] ?: view.URL;
    NSString *reason = [self reason:error];
    self.failed = url;
    BOOL proceed = [reason isEqual:@"certificate"] && [self exceptionFor:url] != nil;
    NSDictionary *event = @{@"kind": @"error", @"reason": reason, @"url": otto_address(url),
        @"host": otto_host(url), @"detail": otto_clip(proceed ? self.untrusted[@"why"] : error.localizedDescription, 400),
        @"proceed": @(proceed)};
    if (self.kind == OttoPagePopup) [self showPopupError:event];
    else [self tell:event];
}
// Nothing came of the address this view was sent to: what was there is.
- (void)stayed {
    [self settle];
    [self record];
    [self tell:@{@"kind": @"stayed", @"url": self.committed.absoluteString ?: @"about:blank"}];
}
- (void)webView:(WKWebView *)view didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    self.provisional = NO;
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webView:view didFailNavigation:navigation withError:error];
    [self report];
}
- (NSDictionary *)exceptionFor:(NSURL *)url {
    NSString *key = [NSString stringWithFormat:@"%@:%ld", url.host.lowercaseString, (long)(url.port ? url.port.integerValue : 443)];
    return [self.untrusted[@"key"] isEqual:key] ? self.untrusted : nil;
}
// `asked` is the address the person said yes to, where the question named one.
// The view may have failed at another since.
- (BOOL)proceed:(id)asked {
    NSDictionary *exception = self.failed ? [self exceptionFor:self.failed] : nil;
    if (!exception || ([asked isKindOfClass:NSString.class] && ![asked isEqual:otto_address(self.failed)])) return NO;
    otto_exceptions()[exception[@"key"]] = exception[@"print"];
    [self.view loadRequest:[NSURLRequest requestWithURL:self.failed]];
    return YES;
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)view {
    // One crash reloads the page. A page that crashes again at once would
    // otherwise reload for ever.
    BOOL again = self.crashed && -self.crashed.timeIntervalSinceNow < 60;
    self.crashed = NSDate.date;
    if (again && self.tabs) { [self tell:@{@"kind": @"error", @"reason": @"crashed", @"url": self.committed.absoluteString ?: @"", @"host": otto_host(self.committed), @"detail": @"", @"proceed": @NO}]; return; }
    if ([self.navigation respondsToSelector:_cmd]) [self.navigation webViewWebContentProcessDidTerminate:view];
    else [view reload];
}

#pragma mark Where a page may go

- (BOOL)inside:(NSURL *)url {
    if (self.kind != OttoPageFile || !url.fileURL || (url.host.length && ![url.host isEqual:@"localhost"])) return NO;
    NSString *real = otto_real(url.path);
    if (!real) return NO;
    if ([real isEqual:self.file]) return YES;
    return self.folder && [real hasPrefix:[self.folder stringByAppendingString:@"/"]];
}
- (void)open:(NSURL *)url background:(BOOL)background {
    [self send:@{@"kind": @"open", @"url": url.absoluteString, @"background": @(background), @"private": @(self.isPrivate)}];
}
- (void)offer:(NSURL *)url {
    // Mail and phone links only. Every other scheme could start an app with
    // data a web page chose.
    NSString *scheme = otto_scheme(url);
    if (![@[@"mailto", @"tel"] containsObject:scheme]) {
        [self tell:@{@"kind": @"blocked", @"scheme": otto_clip(scheme, 40)}];
        return;
    }
    NSURL *app = [NSWorkspace.sharedWorkspace URLForApplicationToOpenURL:url];
    if (!app) return;
    NSString *name = [NSFileManager.defaultManager displayNameAtPath:app.path].stringByDeletingPathExtension;
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"Open this link in %@?", name];
    alert.informativeText = otto_clip([url.absoluteString componentsSeparatedByString:@"?"].firstObject, 120);
    [alert addButtonWithTitle:[NSString stringWithFormat:@"Open %@", name]];
    [alert addButtonWithTitle:@"Cancel"];
    [self ask:alert done:^(__unused NSAlert *a, NSModalResponse r) {
        if (r == NSAlertFirstButtonReturn) [NSWorkspace.sharedWorkspace openURL:url];
    }];
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationAction:(WKNavigationAction *)action
    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    NSURL *url = action.request.URL;
    NSString *scheme = otto_scheme(url);
    BOOL top = !action.targetFrame || action.targetFrame.mainFrame;
    BOOL inside = [self inside:url];
    BOOL clicked = action.navigationType == WKNavigationTypeLinkActivated;
    if (action.shouldPerformDownload) {
        BOOL data = [scheme isEqual:@"data"] && action.sourceFrame.mainFrame;
        decide(otto_web(url) || [scheme isEqual:@"blob"] || data || inside ? WKNavigationActionPolicyDownload : WKNavigationActionPolicyCancel);
        return;
    }
    if (!top) {
        decide([@[@"about", @"data", @"blob", @"http", @"https"] containsObject:scheme] || inside ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
        return;
    }
    if (clicked && action.targetFrame && otto_web(url) && self.kind != OttoPagePopup
        && ((action.modifierFlags & NSEventModifierFlagCommand) || action.buttonNumber == 4)) {
        decide(WKNavigationActionPolicyCancel);
        [self open:url background:!(action.modifierFlags & NSEventModifierFlagShift)];
        return;
    }
    if (self.kind == OttoPageFile) {
        if (inside) { decide(WKNavigationActionPolicyAllow); return; }
        decide(WKNavigationActionPolicyCancel);
        if (otto_web(url)) [self open:url background:NO];
        else if (url.fileURL) [self tell:@{@"kind": @"outside", @"path": otto_clip(otto_line(url.path), 400)}];
        else if (clicked) [self offer:url];
        return;
    }
    // A web page never reaches file:, whoever asks.
    if (otto_web(url) || otto_blank(url) || [scheme isEqual:@"blob"]) { decide(WKNavigationActionPolicyAllow); return; }
    decide(WKNavigationActionPolicyCancel);
    if (clicked) [self offer:url];
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationResponse:(WKNavigationResponse *)response
    decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    NSString *disposition = [response.response isKindOfClass:NSHTTPURLResponse.class]
        ? [(NSHTTPURLResponse *)response.response valueForHTTPHeaderField:@"Content-Disposition"] : nil;
    NSString *form = [[disposition componentsSeparatedByString:@";"].firstObject stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
    BOOL attachment = form && [form caseInsensitiveCompare:@"attachment"] == NSOrderedSame;
    decide(!response.canShowMIMEType || attachment ? WKNavigationResponsePolicyDownload : WKNavigationResponsePolicyAllow);
}
- (void)webView:(WKWebView *)view navigationAction:(WKNavigationAction *)action didBecomeDownload:(WKDownload *)download {
    [OttoDownloads.shared adopt:download label:self.label];
}
- (void)webView:(WKWebView *)view navigationResponse:(WKNavigationResponse *)response didBecomeDownload:(WKDownload *)download {
    [OttoDownloads.shared adopt:download label:self.label];
    // A window opened only to start a download has nothing to show.
    if (self.kind == OttoPagePopup && !self.landed && otto_blank(self.committed)) [self.window performSelector:@selector(close) withObject:nil afterDelay:0];
}

#pragma mark Questions

- (NSWindow *)host { return self.window ?: self.view.window; }
- (void)ask:(NSAlert *)alert done:(void (^)(NSAlert *, NSModalResponse))done {
    OttoQuestion *question = [OttoQuestion new];
    question.alert = alert;
    question.done = done;
    if (!self.live) { [question settle:NSModalResponseAbort]; return; }
    [self.questions addObject:question];
    [self present];
}
// A question from a tab in the background waits until the tab is shown: a
// sheet with another page behind it would lend that page's trust.
- (void)present {
    OttoQuestion *next = self.questions.firstObject;
    NSWindow *window = [self host];
    if (!next || next.shown || !window || self.view.hiddenOrHasHiddenAncestor) return;
    next.shown = YES;
    [next.alert layout];
    __weak OttoPage *weak = self;
    [next.alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse response) {
        [next settle:response];
        OttoPage *me = weak;
        [me.questions removeObject:next];
        [me present];
    }];
    if (next.alert.accessoryView) [next.alert.window makeFirstResponder:next.alert.accessoryView.nextValidKeyView ?: next.alert.accessoryView];
}
- (NSAlert *)dialog:(NSString *)message frame:(WKFrameInfo *)frame {
    self.dialogs++;
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"%@ says", self.kind == OttoPageFile ? otto_line(self.file.lastPathComponent) : otto_origin(frame.securityOrigin)];
    alert.informativeText = otto_clip(message, 2000);
    if (self.dialogs > 2) {
        alert.showsSuppressionButton = YES;
        alert.suppressionButton.title = @"Don't let this page show more messages";
    }
    return alert;
}
- (void)heard:(NSAlert *)alert { if (alert.suppressionButton.state == NSControlStateValueOn) self.muted = YES; }
- (void)webView:(WKWebView *)view runJavaScriptAlertPanelWithMessage:(NSString *)message initiatedByFrame:(WKFrameInfo *)frame
    completionHandler:(void (^)(void))done {
    if (self.muted) { done(); return; }
    NSAlert *alert = [self dialog:message frame:frame];
    [alert addButtonWithTitle:@"OK"];
    [self ask:alert done:^(NSAlert *a, __unused NSModalResponse r) { [self heard:a]; done(); }];
}
- (void)webView:(WKWebView *)view runJavaScriptConfirmPanelWithMessage:(NSString *)message initiatedByFrame:(WKFrameInfo *)frame
    completionHandler:(void (^)(BOOL))done {
    if (self.muted) { done(NO); return; }
    NSAlert *alert = [self dialog:message frame:frame];
    [alert addButtonWithTitle:@"OK"];
    [alert addButtonWithTitle:@"Cancel"];
    [self ask:alert done:^(NSAlert *a, NSModalResponse r) { [self heard:a]; done(r == NSAlertFirstButtonReturn); }];
}
- (void)webView:(WKWebView *)view runJavaScriptTextInputPanelWithPrompt:(NSString *)prompt defaultText:(NSString *)text
    initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSString *))done {
    if (self.muted) { done(nil); return; }
    NSAlert *alert = [self dialog:prompt frame:frame];
    NSTextField *field = [[NSTextField alloc] initWithFrame:NSMakeRect(0, 0, 280, 24)];
    field.stringValue = text ?: @"";
    field.accessibilityLabel = otto_clip(prompt, 200);
    alert.accessoryView = field;
    [alert addButtonWithTitle:@"OK"];
    [alert addButtonWithTitle:@"Cancel"];
    [self ask:alert done:^(NSAlert *a, NSModalResponse r) { [self heard:a]; done(r == NSAlertFirstButtonReturn ? field.stringValue : nil); }];
}
// WebKit has no public hook for "leave this page?". Without one it leaves.
- (void)_webView:(WKWebView *)view runBeforeUnloadConfirmPanelWithMessage:(NSString *)message initiatedByFrame:(WKFrameInfo *)frame
    completionHandler:(void (^)(BOOL))done {
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"Leave this page?";
    alert.informativeText = [NSString stringWithFormat:@"%@ says that changes you made may not be saved.", otto_origin(frame.securityOrigin)];
    [alert addButtonWithTitle:@"Leave"];
    [alert addButtonWithTitle:@"Stay"];
    [self ask:alert done:^(__unused NSAlert *a, NSModalResponse r) { done(r == NSAlertFirstButtonReturn || r == NSModalResponseAbort); }];
}
- (void)webView:(WKWebView *)view didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge completionHandler:(OttoChallenge)done {
    NSURLProtectionSpace *space = challenge.protectionSpace;
    NSString *method = space.authenticationMethod;
    if ([method isEqual:NSURLAuthenticationMethodServerTrust]) {
        __weak OttoPage *weak = self;
        otto_trust(space, ^(NSString *key, NSString *print, NSString *why) {
            // Several resources of one page can fail. Only the page's own
            // host can be continued to.
            OttoPage *me = weak;
            NSURL *url = me.view.URL;
            if (!url.host || [url.host.lowercaseString isEqual:space.host.lowercaseString]) me.untrusted = @{@"key": key, @"print": print, @"why": why};
        }, done);
        return;
    }
    BOOL password = [@[NSURLAuthenticationMethodDefault, NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodNTLM] containsObject:method];
    // Another site's picture or frame must not be able to ask for a password
    // over this page.
    BOOL own = [view.URL.host.lowercaseString isEqual:space.host.lowercaseString];
    if (!password || space.isProxy || !own) { done(NSURLSessionAuthChallengePerformDefaultHandling, nil); return; }
    NSString *site = space.port == 80 || space.port == 443 ? space.host : [NSString stringWithFormat:@"%@:%ld", space.host, (long)space.port];
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"Sign in to %@", site];
    NSMutableArray *lines = [NSMutableArray new];
    if (challenge.previousFailureCount) [lines addObject:@"The user name or password was not accepted."];
    if (space.realm.length) [lines addObject:[NSString stringWithFormat:@"The site calls this area “%@”.", otto_clip(space.realm, 120)]];
    if (!space.receivesCredentialSecurely) [lines addObject:@"This connection is not encrypted. Other people on the network could read your password."];
    alert.informativeText = [lines componentsJoinedByString:@"\n"];
    NSTextField *user = [[NSTextField alloc] initWithFrame:NSMakeRect(0, 32, 280, 24)];
    NSSecureTextField *secret = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0, 0, 280, 24)];
    user.placeholderString = user.accessibilityLabel = @"User name";
    secret.placeholderString = secret.accessibilityLabel = @"Password";
    user.stringValue = challenge.proposedCredential.user ?: @"";
    NSView *form = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 280, 56)];
    [form addSubview:user];
    [form addSubview:secret];
    user.nextKeyView = secret;
    form.nextKeyView = user;
    alert.accessoryView = form;
    [alert addButtonWithTitle:@"Sign In"];
    [alert addButtonWithTitle:@"Cancel"];
    [self ask:alert done:^(__unused NSAlert *a, NSModalResponse r) {
        if (r == NSAlertFirstButtonReturn) {
            done(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialWithUser:user.stringValue password:secret.stringValue persistence:NSURLCredentialPersistenceForSession]);
        } else {
            // The server's own "sign-in needed" page is shown.
            done(NSURLSessionAuthChallengePerformDefaultHandling, nil);
        }
        secret.stringValue = @"";
    }];
}
- (void)webView:(WKWebView *)view requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin initiatedByFrame:(WKFrameInfo *)frame
    type:(WKMediaCaptureType)type decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(12.0)) {
    NSBundle *bundle = NSBundle.mainBundle;
    BOOL camera = type != WKMediaCaptureTypeMicrophone, microphone = type != WKMediaCaptureTypeCamera;
    // macOS ends an app that asks for a device it does not describe.
    BOOL described = (!camera || [bundle objectForInfoDictionaryKey:@"NSCameraUsageDescription"])
        && (!microphone || [bundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]);
    // Wry grants when nobody decides. WebKit's own prompt names the site.
    decide(described && !view.hiddenOrHasHiddenAncestor ? WKPermissionDecisionPrompt : WKPermissionDecisionDeny);
}
- (void)webView:(WKWebView *)view runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters initiatedByFrame:(WKFrameInfo *)frame
    completionHandler:(void (^)(NSArray<NSURL *> *))done {
    NSWindow *window = [self host];
    if (!window || view.hiddenOrHasHiddenAncestor) { done(nil); return; }
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.canChooseFiles = YES;
    panel.canChooseDirectories = parameters.allowsDirectories;
    panel.allowsMultipleSelection = parameters.allowsMultipleSelection;
    panel.message = [NSString stringWithFormat:@"Choose what to give to %@.", self.kind == OttoPageFile ? otto_line(self.file.lastPathComponent) : otto_origin(frame.securityOrigin)];
    panel.prompt = @"Choose";
    [panel beginSheetModalForWindow:window completionHandler:^(NSModalResponse response) {
        done(response == NSModalResponseOK ? panel.URLs : nil);
    }];
}

#pragma mark New windows

- (WKWebView *)webView:(WKWebView *)view createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
    forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    // WebKit gives no address for a bare window.open().
    NSURL *url = action.request.URL;
    if (!self.live) return nil;
    if (self.kind == OttoPageFile) {
        // Pages from disk hand out no window handle: a web page must not
        // hold a reference into them.
        if (otto_web(url)) [self open:url background:NO];
        else if ([self inside:url]) [self tell:@{@"kind": @"open-file", @"path": otto_real(url.path)}];
        return nil;
    }
    if (!otto_blank(url) && !otto_web(url) && ![otto_scheme(url) isEqual:@"blob"]) { [self offer:url]; return nil; }
    BOOL sized = features.width || features.height;
    // Until something loads, the opener decides what the new window shows. So
    // it starts as a blank page of theirs, whatever address they asked for.
    WKSecurityOrigin *source = action.sourceFrame.securityOrigin;
    NSString *from = source.host.length ? otto_origin(source) : otto_web(self.committed) ? otto_host(self.committed) : self.from ?: @"another page";
    // An ordinary link to a new tab has no opener by standard.
    if (action.navigationType == WKNavigationTypeLinkActivated && otto_web(url) && !sized) {
        [self open:url background:(action.modifierFlags & NSEventModifierFlagCommand) != 0];
        return nil;
    }
    if (!sized && self.tabs && self.kind == OttoPageWeb) {
        void *tab = otto_browser_adopt(self.label.UTF8String, (__bridge void *)configuration, from.UTF8String);
        if (tab) {
            WKWebView *child = (__bridge WKWebView *)tab;
            otto_page(child).opener = self;
            otto_page(child).from = from;
            return child;
        }
    }
    if (otto_popups().count >= MaxPopups) { [self tell:@{@"kind": @"blocked", @"scheme": @"popup"}]; return nil; }
    return [self popup:configuration features:features from:from];
}
- (WKWebView *)popup:(WKWebViewConfiguration *)configuration features:(WKWindowFeatures *)features from:(NSString *)from {
    NSWindow *parent = [self host];
    NSRect screen = (parent.screen ?: NSScreen.mainScreen).visibleFrame;
    CGFloat width = MIN(MAX(features.width.doubleValue ?: 720, 360), screen.size.width);
    CGFloat height = MIN(MAX(features.height.doubleValue ?: 640, 280), screen.size.height - 60);
    NSRect frame = NSMakeRect(NSMidX(parent.frame) - width / 2, NSMidY(parent.frame) - height / 2, width, height);
    NSWindow *window = [[NSWindow alloc] initWithContentRect:frame
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.tabbingMode = NSWindowTabbingModeDisallowed;
    window.restorable = NO;
    WKWebView *view = [[WKWebView alloc] initWithFrame:window.contentView.bounds configuration:configuration];
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    view.customUserAgent = self.view.customUserAgent;
    [window.contentView addSubview:view];
    OttoPage *page = [OttoPage new];
    page.kind = OttoPagePopup;
    page.label = self.label;
    page.tabs = self.tabs;
    page.isPrivate = self.isPrivate;
    page.opener = self;
    page.from = from;
    page.window = window;
    [page attach:view];
    // The address stays visible: a sign-in window without one could be any
    // page that looks like the real thing.
    NSStackView *bar = [NSStackView new];
    bar.edgeInsets = NSEdgeInsetsMake(0, 12, 6, 12);
    bar.spacing = 6;
    page.lock = [NSImageView new];
    [bar addArrangedSubview:page.lock];
    // The page picks the width. When it is short of room the path goes first,
    // and of the host its start: who it belongs to is written at its end.
    NSTextField *(^part)(NSString *, NSLineBreakMode, NSLayoutPriority) = ^(NSString *name, NSLineBreakMode cut, NSLayoutPriority keep) {
        NSTextField *label = [NSTextField labelWithString:@""];
        label.selectable = YES;
        label.usesSingleLineMode = YES;
        label.lineBreakMode = cut;
        label.font = [NSFont systemFontOfSize:12];
        label.accessibilityLabel = name;
        [label setContentCompressionResistancePriority:keep forOrientation:NSLayoutConstraintOrientationHorizontal];
        [label setContentHuggingPriority:751 forOrientation:NSLayoutConstraintOrientationHorizontal];
        [bar addArrangedSubview:label];
        // Labels keep a margin of their own; the address reads as one.
        [bar setCustomSpacing:-2 afterView:label];
        return label;
    };
    page.lead = part(@"Connection", NSLineBreakByClipping, 400);
    page.address = part(@"Address", NSLineBreakByTruncatingHead, 300);
    page.rest = part(@"Path", NSLineBreakByTruncatingTail, 1);
    bar.frame = NSMakeRect(0, 0, width, 26);
    NSTitlebarAccessoryViewController *accessory = [NSTitlebarAccessoryViewController new];
    accessory.view = bar;
    accessory.layoutAttribute = NSLayoutAttributeBottom;
    [window addTitlebarAccessoryViewController:accessory];
    [window setFrame:[window constrainFrameRect:window.frame toScreen:parent.screen] display:NO];
    window.delegate = page;
    [otto_popups() addObject:page];
    [page refreshWindow];
    [window makeKeyAndOrderFront:nil];
    [window makeFirstResponder:view];
    return view;
}
- (void)refreshWindow {
    [self settle];
    NSString *security = [self security];
    BOOL safe = [security isEqual:@"secure"];
    BOOL odd = [@[@"insecure", @"mixed", @"exception"] containsObject:security];
    self.window.title = self.view.title.length ? otto_clip(otto_line(self.view.title), 200) : @"New window";
    NSURL *url = self.committed;
    BOOL loading = self.view.loading;
    NSMutableArray *notes = [NSMutableArray new];
    if (self.isPrivate) [notes addObject:@"Private"];
    if (loading) [notes addObject:@"Loading…"];
    self.window.subtitle = [notes componentsJoinedByString:@" · "];
    NSString *lead, *host, *rest;
    otto_split(url, &lead, &host, &rest);
    if (otto_blank(url)) {
        lead = [NSString stringWithFormat:@"%@ · opened by ", loading ? @"Loading…" : @"about:blank"];
        host = self.from;
    } else if (safe) lead = @"";
    self.lead.stringValue = lead;
    self.address.stringValue = host ?: @"";
    self.rest.stringValue = otto_clip(rest ?: otto_blank(url) ? @"" : otto_line(url.absoluteString), 300);
    for (NSTextField *label in @[self.lead, self.address, self.rest]) {
        label.hidden = !label.stringValue.length;
        label.toolTip = url.absoluteString;
    }
    self.lock.image = safe || odd ? [NSImage imageWithSystemSymbolName:safe ? @"lock.fill" : @"exclamationmark.triangle.fill" accessibilityDescription:safe ? @"Secure connection" : @"Connection is not secure"] : nil;
    self.lock.hidden = self.lock.image == nil;
    self.lock.contentTintColor = safe ? NSColor.secondaryLabelColor : NSColor.systemOrangeColor;
    self.lead.textColor = odd ? NSColor.systemOrangeColor : NSColor.secondaryLabelColor;
    self.address.textColor = NSColor.labelColor;
    self.rest.textColor = NSColor.secondaryLabelColor;
}
- (void)showPopupError:(NSDictionary *)event {
    NSAlert *alert = [NSAlert new];
    BOOL proceed = [event[@"proceed"] boolValue];
    alert.messageText = proceed ? [NSString stringWithFormat:@"%@ can't prove that it is %@", @"This site", event[@"host"]] : [NSString stringWithFormat:@"%@ didn't open", event[@"host"]];
    alert.informativeText = event[@"detail"];
    alert.alertStyle = proceed ? NSAlertStyleCritical : NSAlertStyleWarning;
    [alert addButtonWithTitle:@"Close Window"];
    [alert addButtonWithTitle:proceed ? @"Continue Anyway" : @"Try Again"];
    [self ask:alert done:^(__unused NSAlert *a, NSModalResponse r) {
        if (r == NSAlertFirstButtonReturn) [self.window performSelector:@selector(close) withObject:nil afterDelay:0];
        else if (r == NSAlertSecondButtonReturn) {
            if (proceed) [self proceed:event[@"url"]];
            else if (self.failed) [self.view loadRequest:[NSURLRequest requestWithURL:self.failed]];
        }
    }];
}
- (void)webViewDidClose:(WKWebView *)view {
    if (self.kind == OttoPagePopup) [self.window performSelector:@selector(close) withObject:nil afterDelay:0];
    else [self tell:@{@"kind": @"closed"}];
}
- (void)windowWillClose:(NSNotification *)note {
    [self detach];
    NSWindow *back = self.opener.live ? [self.opener host] : nil;
    self.window.delegate = nil;
    [self.view removeFromSuperview];
    [back makeKeyAndOrderFront:nil];
    // Last: this can release the page.
    dispatch_async(dispatch_get_main_queue(), ^{ [otto_popups() removeObject:self]; });
}

#pragma mark Local files

static void otto_changed(__unused ConstFSEventStreamRef stream, void *info, __unused size_t count, void *paths,
    const FSEventStreamEventFlags flags[], __unused const FSEventStreamEventId ids[]) {
    [(__bridge OttoPage *)info changed:(__bridge NSArray *)paths flags:flags];
}
// WebKit's sandbox lets every page read the system's temporary folders, and a
// reused web process keeps the folders of the page before it. This list holds
// file: requests of this one view to what the person opened.
- (void)confine:(void (^)(BOOL))done {
    NSString *(^pattern)(NSString *, BOOL) = ^(NSString *path, BOOL folder) {
        return [@"^" stringByAppendingString:[NSRegularExpression escapedPatternForString:[NSURL fileURLWithPath:path isDirectory:folder].absoluteString]];
    };
    NSMutableArray *rules = [NSMutableArray new];
    void (^add)(NSString *, NSString *) = ^(NSString *filter, NSString *type) {
        [rules addObject:@{@"trigger": @{@"url-filter": filter, @"url-filter-is-case-sensitive": @YES}, @"action": @{@"type": type}}];
    };
    add(@"^file:", @"block");
    NSString *file = pattern(self.file, NO);
    add([file stringByAppendingString:@"$"], @"ignore-previous-rules");
    add([file stringByAppendingString:@"[?#]"], @"ignore-previous-rules");
    if (self.folder) add(pattern(self.folder, YES), @"ignore-previous-rules");
    NSString *name = [@"otto-file-" stringByAppendingString:NSUUID.UUID.UUIDString];
    WKContentRuleListStore *store = WKContentRuleListStore.defaultStore;
    __weak OttoPage *weak = self;
    [store compileContentRuleListForIdentifier:name encodedContentRuleList:otto_json(rules) completionHandler:^(WKContentRuleList *list, __unused NSError *error) {
        if (list) [weak.view.configuration.userContentController addContentRuleList:list];
        [store removeContentRuleListForIdentifier:name completionHandler:^(__unused NSError *e) {}];
        done(list != nil);
    }];
}
- (void)load {
    NSURL *file = [NSURL fileURLWithPath:self.file isDirectory:NO];
    NSURL *access = self.folder ? [NSURL fileURLWithPath:self.folder isDirectory:YES] : file;
    [self.view loadFileURL:file allowingReadAccessToURL:access];
}
- (void)watch {
    FSEventStreamContext context = {0, (__bridge void *)self, NULL, NULL, NULL};
    self.stream = FSEventStreamCreate(NULL, otto_changed, &context, (__bridge CFArrayRef)@[self.folder ?: self.file],
        kFSEventStreamEventIdSinceNow, 0.25, kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagUseCFTypes);
    if (!self.stream) return;
    FSEventStreamSetDispatchQueue(self.stream, dispatch_get_main_queue());
    FSEventStreamStart(self.stream);
}
- (void)unwatch {
    if (!self.stream) return;
    FSEventStreamStop(self.stream);
    FSEventStreamInvalidate(self.stream);
    FSEventStreamRelease(self.stream);
    self.stream = NULL;
}
- (void)changed:(NSArray<NSString *> *)paths flags:(const FSEventStreamEventFlags *)flags {
    if (!self.live) return;
    NSSet *kinds = [NSSet setWithArray:@[@"html", @"htm", @"xhtml", @"css", @"js", @"mjs", @"json", @"csv", @"svg", @"png", @"jpg", @"jpeg", @"gif", @"webp", @"avif", @"woff", @"woff2", @"wasm", @"txt", @"md"]];
    BOOL touched = NO;
    for (NSUInteger i = 0; i < paths.count && !touched; i++) {
        NSString *path = paths[i];
        if ([path isEqual:self.file] || (flags[i] & kFSEventStreamEventFlagMustScanSubDirs)) { touched = YES; break; }
        if (!self.folder || ![path hasPrefix:self.folder]) continue;
        NSString *rest = [path substringFromIndex:self.folder.length];
        BOOL quiet = [rest containsString:@"/."] || [rest containsString:@"/node_modules/"];
        touched = !quiet && [kinds containsObject:path.pathExtension.lowercaseString];
    }
    if (!touched) return;
    if (![NSFileManager.defaultManager fileExistsAtPath:self.file]) {
        if (!self.missing) { self.missing = YES; [self tell:@{@"kind": @"missing"}]; }
        return;
    }
    if (self.missing) { self.missing = NO; [self load]; return; }
    __weak OttoPage *weak = self;
    [self typed:^(BOOL typed) {
        // A reload would throw away what the person wrote.
        if (typed) [weak tell:@{@"kind": @"changed"}];
        else [weak.view reload];
    }];
}

#pragma mark Suspension

- (void)typed:(void (^)(BOOL))done {
    if (self.typedInFrame) { done(YES); return; }
    [self.view callAsyncJavaScript:@"return typeof ottoTyped !== 'function' || ottoTyped()" arguments:nil inFrame:nil inContentWorld:otto_world()
        completionHandler:^(id result, __unused NSError *error) { done(![result isKindOfClass:NSNumber.class] || [result boolValue]); }];
}
// Why this tab must stay loaded, or nil.
- (NSString *)held {
    WKWebView *view = self.view;
    if (!view.hiddenOrHasHiddenAncestor) return @"visible";
    if (self.questions.count) return @"dialog";
    if (view.loading) return @"loading";
    // Its cookies and storage exist only while it is open.
    if (self.isPrivate) return @"private";
    // Unloading either side would cut window.opener.
    if (self.opener.live) return @"linked";
    for (OttoPage *page in otto_pages()) if (page.live && page.opener == self) return @"linked";
    if ([OttoDownloads.shared busy:self.label]) return @"download";
    if (@available(macOS 12.0, *)) {
        if (view.cameraCaptureState != WKMediaCaptureStateNone || view.microphoneCaptureState != WKMediaCaptureStateNone) return @"capture";
    }
    if (@available(macOS 13.0, *)) if (view.fullscreenState != WKFullscreenStateNotInFullscreen) return @"fullscreen";
    @try {
        id inspector = [view valueForKey:@"_inspector"];
        if ([[inspector valueForKey:@"visible"] boolValue]) return @"inspector";
    } @catch (NSException *e) {}
    return nil;
}
- (void)suspend:(void *)context {
    NSString *held = [self held];
    if (held) { otto_answer(context, @{@"suspended": @NO, @"reason": held}, nil); return; }
    __block BOOL answered = NO;
    void (^answer)(NSDictionary *) = ^(NSDictionary *what) {
        if (answered) return;
        answered = YES;
        otto_answer(context, what, nil);
    };
    // A page caught in a loop never answers. It stays loaded, and the caller
    // goes on to the next one.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, SuspendAnswerSeconds * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        answer(@{@"suspended": @NO, @"reason": @"busy"});
    });
    [self.view requestMediaPlaybackStateWithCompletionHandler:^(WKMediaPlaybackState state) {
        if (state == WKMediaPlaybackStatePlaying) { answer(@{@"suspended": @NO, @"reason": @"playing"}); return; }
        [self typed:^(BOOL typed) {
            if (answered) return;
            // Everything may have changed while WebKit answered.
            NSString *late = typed ? @"typed" : self.live ? [self held] : @"closed";
            if (late) { answer(@{@"suspended": @NO, @"reason": late}); return; }
            id saved = self.kind == OttoPageFile ? nil : self.view.interactionState;
            if (saved) {
                if (otto_saved().count >= MaxSaved) [otto_saved() removeAllObjects];
                otto_saved()[self.label] = saved;
            }
            answer(@{@"suspended": @YES, @"url": self.committed.absoluteString ?: @""});
        }];
    }];
}

#pragma mark Tools

- (void)print {
    NSWindow *window = [self host];
    if (!window || self.view.hiddenOrHasHiddenAncestor) return;
    NSPrintInfo *info = [NSPrintInfo.sharedPrintInfo copy];
    info.horizontalPagination = NSPrintingPaginationModeFit;
    info.verticalPagination = NSPrintingPaginationModeAutomatic;
    NSPrintOperation *operation = [self.view printOperationWithPrintInfo:info];
    operation.view.frame = self.view.bounds;
    operation.jobTitle = self.view.title.length ? self.view.title : @"Page";
    [operation runOperationModalForWindow:window delegate:nil didRunSelector:NULL contextInfo:NULL];
}
// window.print()
- (void)_webView:(WKWebView *)view printFrame:(id)frame pdfFirstPageSize:(CGSize)size completionHandler:(void (^)(void))done {
    [self print];
    done();
}
// A picture of the page as it is, for Otto to show where the page was while a
// menu or dialog of Otto's lies over it (a native view paints above both).
- (void)snapshot:(void *)context {
    WKSnapshotConfiguration *config = [WKSnapshotConfiguration new];
    config.afterScreenUpdates = NO;
    [self.view takeSnapshotWithConfiguration:config completionHandler:^(NSImage *image, __unused NSError *error) {
        CGImageRef picture = CGImageRetain([image CGImageForProposedRect:NULL context:nil hints:nil]);
        if (!picture) { otto_answer(context, nil, @"This page could not be pictured."); return; }
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0), ^{
            NSBitmapImageRep *bits = [[NSBitmapImageRep alloc] initWithCGImage:picture];
            CGImageRelease(picture);
            NSData *jpeg = [bits representationUsingType:NSBitmapImageFileTypeJPEG properties:@{NSImageCompressionFactor: @0.7}];
            NSString *text = [@"data:image/jpeg;base64," stringByAppendingString:[jpeg base64EncodedStringWithOptions:0] ?: @""];
            dispatch_async(dispatch_get_main_queue(), ^{ otto_answer(context, @{@"image": text}, nil); });
        });
    }];
}
- (void)pdf:(void *)context {
    NSWindow *window = [self host];
    if (!window) { otto_answer(context, nil, @"Show the tab first."); return; }
    NSSavePanel *panel = [NSSavePanel savePanel];
    NSString *name = [otto_clip(self.view.title.length ? otto_line(self.view.title) : otto_host(self.committed), 80) stringByReplacingOccurrencesOfString:@"/" withString:@"-"];
    panel.nameFieldStringValue = [[name stringByReplacingOccurrencesOfString:@":" withString:@"-"] stringByAppendingPathExtension:@"pdf"];
    panel.canCreateDirectories = YES;
    [panel beginSheetModalForWindow:window completionHandler:^(NSModalResponse response) {
        if (response != NSModalResponseOK) { otto_answer(context, @{@"saved": @NO}, nil); return; }
        [self.view createPDFWithConfiguration:nil completionHandler:^(NSData *data, NSError *error) {
            NSError *failed = error;
            if (data) [data writeToURL:panel.URL options:NSDataWritingAtomic error:&failed];
            if (!data || failed) otto_answer(context, nil, failed.localizedDescription ?: @"The page could not be saved as a PDF.");
            else otto_answer(context, @{@"saved": @YES}, nil);
        }];
    }];
}
- (void)find:(NSString *)text backwards:(BOOL)backwards context:(void *)context {
    if (!text.length) {
        [self.view evaluateJavaScript:@"getSelection().removeAllRanges()" inFrame:nil inContentWorld:otto_world() completionHandler:nil];
        otto_answer(context, @{@"found": @NO}, nil);
        return;
    }
    WKFindConfiguration *config = [WKFindConfiguration new];
    config.backwards = backwards;
    config.wraps = YES;
    config.caseSensitive = NO;
    [self.view findString:text withConfiguration:config completionHandler:^(WKFindResult *result) {
        otto_answer(context, @{@"found": @(result.matchFound)}, nil);
    }];
}
- (void)act:(NSString *)action value:(id)value context:(void *)context {
    WKWebView *view = self.view;
    if ([action isEqual:@"find"]) {
        NSDictionary *query = [value isKindOfClass:NSDictionary.class] ? value : @{};
        NSString *text = [query[@"text"] isKindOfClass:NSString.class] ? query[@"text"] : @"";
        [self find:otto_clip(text, 1000) backwards:[query[@"backwards"] isEqual:@YES] context:context];
        return;
    }
    if ([action isEqual:@"pdf"]) { [self pdf:context]; return; }
    if ([action isEqual:@"snapshot"]) { [self snapshot:context]; return; }
    if ([action isEqual:@"suspend"]) { [self suspend:context]; return; }
    if ([action isEqual:@"back"]) [view goBack];
    else if ([action isEqual:@"forward"]) [view goForward];
    else if ([action isEqual:@"stop"]) [view stopLoading];
    else if ([action isEqual:@"reload"]) {
        // After a failed load WebKit would reload the page before it.
        if (self.kind == OttoPageFile && (self.failed || self.missing)) { self.missing = NO; [self load]; }
        else if (self.failed) [view loadRequest:[NSURLRequest requestWithURL:self.failed]];
        else [view reload];
    }
    else if ([action isEqual:@"reload-fresh"]) [view reloadFromOrigin];
    else if ([action isEqual:@"print"]) [self print];
    else if ([action isEqual:@"proceed"]) { otto_answer(context, @([self proceed:value]), nil); return; }
    else if ([action isEqual:@"focus"]) [view.window makeFirstResponder:view];
    else if ([action isEqual:@"report"]) [self report];
    else if ([action isEqual:@"zoom"]) {
        double zoom = [value isKindOfClass:NSNumber.class] ? [value doubleValue] : 0;
        if (!(zoom >= 0.25 && zoom <= 5)) { otto_answer(context, nil, @"Choose a zoom from 25% to 500%."); return; }
        view.pageZoom = zoom;
    }
    else { otto_answer(context, nil, @"Unknown browser action."); return; }
    otto_answer(context, nil, nil);
}
@end

#pragma mark - Keys

// Keys typed in a page go to WebKit, never to Otto's own document. These few
// belong to the browser around the page.
static NSString *otto_chord(NSEvent *event) {
    NSEventModifierFlags flags = event.modifierFlags & (NSEventModifierFlagCommand | NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl);
    NSString *key = event.charactersIgnoringModifiers.lowercaseString;
    if (flags == (NSEventModifierFlagCommand | NSEventModifierFlagShift)) {
        if ([key isEqual:@"g"]) return @"find-previous";
        if ([key isEqual:@"+"] || [key isEqual:@"="]) return @"zoom-in";
        return nil;
    }
    if (flags != NSEventModifierFlagCommand) return nil;
    return @{@"f": @"find", @"g": @"find-next", @"l": @"address", @"r": @"reload", @"p": @"print",
        @"=": @"zoom-in", @"+": @"zoom-in", @"-": @"zoom-out", @"0": @"zoom-reset", @"[": @"back", @"]": @"forward", @"w": @"close"}[key];
}
static OttoPage *otto_focused(NSWindow *window) {
    NSResponder *responder = window.firstResponder;
    if (![responder isKindOfClass:NSView.class]) return nil;
    for (NSView *view = (NSView *)responder; view; view = view.superview) {
        if ([view isKindOfClass:WKWebView.class]) return otto_page((WKWebView *)view);
    }
    return nil;
}
bool otto_browser_key(void *raw) {
    NSEvent *event = (__bridge NSEvent *)raw;
    OttoPage *page = otto_focused(event.window);
    NSString *chord = page ? otto_chord(event) : nil;
    if (!chord) return false;
    if (page.kind == OttoPagePopup) {
        WKWebView *view = page.view;
        if ([chord isEqual:@"close"]) [page.window performClose:nil];
        else if ([chord isEqual:@"reload"]) [view reload];
        else if ([chord isEqual:@"print"]) [page print];
        else if ([chord isEqual:@"zoom-in"]) view.pageZoom = MIN(3, view.pageZoom + 0.1);
        else if ([chord isEqual:@"zoom-out"]) view.pageZoom = MAX(0.5, view.pageZoom - 0.1);
        else if ([chord isEqual:@"zoom-reset"]) view.pageZoom = 1;
        else return false;
        return true;
    }
    // Close Tab is a menu command and already reaches Otto.
    if (!page.tabs || [chord isEqual:@"close"]) return false;
    [page tell:@{@"kind": @"chord", @"chord": chord}];
    return true;
}
static void otto_listen(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
            return otto_browser_key((__bridge void *)event) ? nil : event;
        }];
    });
}

#pragma mark - Called from Rust, on the main thread

// kind: 0 a web page, 1 a file. folder is NULL when only the file may be read.
void otto_browser_install(void *ptr, const char *label, int kind, bool tabs, bool private, const char *file, const char *folder) {
    WKWebView *view = (__bridge WKWebView *)ptr;
    OttoPage *page = [OttoPage new];
    page.label = @(label);
    page.kind = kind;
    page.tabs = tabs;
    page.isPrivate = private;
    [page attach:view];
    otto_listen();
    if (kind != OttoPageFile) return;
    page.file = file ? otto_real(@(file)) : nil;
    page.folder = folder ? otto_real(@(folder)) : nil;
    // Neighbouring files through fetch() and modules. WebKit's sandbox still
    // limits reads to the folder given to loadFileURL.
    @try { [view.configuration.preferences setValue:@YES forKey:@"allowFileAccessFromFileURLs"]; } @catch (NSException *e) {}
    if (!page.file) return;
    [page confine:^(BOOL ready) {
        if (!page.live) return;
        if (!ready) {
            [page tell:@{@"kind": @"error", @"reason": @"file", @"url": @"", @"host": otto_line(page.file.lastPathComponent), @"detail": @"This file could not be opened safely.", @"proceed": @NO}];
            return;
        }
        [page load];
        [page watch];
    }];
}
void otto_browser_detach(void *ptr) { [otto_page((__bridge WKWebView *)ptr) detach]; }
void otto_browser_shown(void *ptr) { [otto_page((__bridge WKWebView *)ptr) present]; }
bool otto_browser_hidden(void *ptr) { return ((__bridge WKWebView *)ptr).hiddenOrHasHiddenAncestor; }
void otto_browser_clear_files(const uint8_t *store) {
    if (@available(macOS 14.0, *)) {
        NSUUID *name = [[NSUUID alloc] initWithUUIDBytes:store];
        [[WKWebsiteDataStore dataStoreForIdentifier:name] removeDataOfTypes:WKWebsiteDataStore.allWebsiteDataTypes
            modifiedSince:NSDate.distantPast completionHandler:^{}];
    }
}
// In full screen the view lives in WebKit's own window. Moving or hiding it
// from here would break that window.
bool otto_browser_fullscreen(void *ptr) {
    if (@available(macOS 13.0, *)) return ((__bridge WKWebView *)ptr).fullscreenState != WKFullscreenStateNotInFullscreen;
    return false;
}
void otto_browser_act(void *ptr, const char *action, const char *json, void *context) {
    OttoPage *page = otto_page((__bridge WKWebView *)ptr);
    if (!page) { otto_answer(context, nil, @"This tab is not a browser page."); return; }
    NSData *data = [NSData dataWithBytes:json length:strlen(json)];
    id value = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingFragmentsAllowed error:nil];
    [page act:@(action) value:value context:context];
}
bool otto_browser_restore(void *ptr, const char *label) {
    id saved = otto_saved()[@(label)];
    if (!saved) return false;
    [otto_saved() removeObjectForKey:@(label)];
    ((__bridge WKWebView *)ptr).interactionState = saved;
    return true;
}
void otto_browser_forget(const char *label) { [otto_saved() removeObjectForKey:@(label)]; }
bool otto_browser_download_cancel(const char *key) { return [OttoDownloads.shared cancel:@(key)]; }
bool otto_browser_download_reveal(const char *key) {
    NSString *path = OttoDownloads.shared.saved[@(key)];
    if (!path || ![NSFileManager.defaultManager fileExistsAtPath:path]) return false;
    [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[[NSURL fileURLWithPath:path]]];
    return true;
}
