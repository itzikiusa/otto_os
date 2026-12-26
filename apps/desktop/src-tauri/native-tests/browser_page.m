// Drives src/native/browser.m against a real WKWebView and a small local
// server, without the app, its bridge or its data. Run it with ./run.sh.
// The Rust callbacks are stubs below; everything else is the shipped code.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

void otto_browser_install(void *, const char *, int, bool, bool, const char *, const char *);
void otto_browser_detach(void *);
void otto_browser_shown(void *);
void otto_browser_act(void *, const char *, const char *, void *);
bool otto_browser_restore(void *, const char *);
bool otto_browser_key(void *);

static NSString *const Web = @"http://127.0.0.1:38471";
static NSString *const Secure = @"https://127.0.0.1:38472";

static NSMutableArray<NSDictionary *> *events;
static NSMutableDictionary<NSNumber *, NSString *> *replies;
static NSWindow *win;
static WKWebView *adopted;
static NSString *downloaded, *out, *adoptedFrom, *address;
static NSMutableSet<NSString *> *reserved;
static NSUInteger saves;
static int failures;

#pragma mark - What Rust answers in the app

void otto_browser_event(const char *label, const char *json) {
    NSData *data = [@(json) dataUsingEncoding:NSUTF8StringEncoding];
    id event = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingFragmentsAllowed error:nil];
    // The app drops what is not an event, so an unreadable one is a lost one.
    if ([event isKindOfClass:NSDictionary.class]) {
        NSMutableDictionary *named = [event mutableCopy];
        named[@"label"] = @(label);
        [events addObject:named];
    } else {
        [events addObject:@{@"kind": @"unreadable"}];
    }
    if (getenv("V")) printf("  event %s %s\n", label, json);
}
void otto_browser_reply(void *context, const char *json, const char *error) {
    replies[@((long)context)] = error ? [@"ERR " stringByAppendingString:@(error)] : @(json);
}
// As downloads.rs: a name on disk or held by a running download is taken.
char *otto_browser_download_path(const char *suggested) {
    NSString *name = @(suggested), *path = [out stringByAppendingPathComponent:name];
    for (int n = 1; [NSFileManager.defaultManager fileExistsAtPath:path] || [reserved containsObject:path]; n++) {
        path = [out stringByAppendingPathComponent:[NSString stringWithFormat:@"%d-%@", n, name]];
    }
    [reserved addObject:path];
    return strdup(path.fileSystemRepresentation);
}
void otto_browser_download_ended(const char *path) { [reserved removeObject:@(path)]; }
void otto_browser_downloaded(const char *path) { downloaded = @(path); saves++; }
void otto_browser_address(const char *label, const char *url) { address = @(url); }

static WKWebView *make(WKWebViewConfiguration *config) {
    if (!config) {
        config = [WKWebViewConfiguration new];
        config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    }
    WKWebView *view = [[WKWebView alloc] initWithFrame:win.contentView.bounds configuration:config];
    [win.contentView addSubview:view];
    return view;
}
void *otto_browser_adopt(const char *label, void *config, const char *from) {
    adoptedFrom = @(from);
    adopted = make((__bridge id)config);
    otto_browser_install((__bridge void *)adopted, "adopted", 0, true, false, NULL, NULL);
    return (__bridge void *)adopted;
}

#pragma mark - Helpers

static BOOL until(double seconds, BOOL (^done)(void)) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (end.timeIntervalSinceNow > 0) {
        if (done()) return YES;
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:0.02]
                                               inMode:NSDefaultRunLoopMode dequeue:YES];
        if (event) [NSApp sendEvent:event];
    }
    return done();
}
static void settle(double seconds) { until(seconds, ^{ return NO; }); }

static void ok(BOOL passed, NSString *what) {
    printf("%s %s\n", passed ? "PASS" : "FAIL", what.UTF8String);
    fflush(stdout);
    if (!passed) failures++;
}

/// Run a script in the page's own world, as its own code would.
static id js(WKWebView *view, NSString *script) {
    __block id result = nil;
    __block BOOL done = NO;
    [view evaluateJavaScript:script completionHandler:^(id value, NSError *error) {
        result = value ?: error.userInfo[@"WKJavaScriptExceptionMessage"];
        done = YES;
    }];
    until(5, ^{ return done; });
    return result;
}
static NSString *jsAsync(WKWebView *view, NSString *body) {
    __block id result = nil;
    __block BOOL done = NO;
    [view callAsyncJavaScript:body arguments:nil inFrame:nil inContentWorld:WKContentWorld.pageWorld
            completionHandler:^(id value, NSError *error) {
        result = value ?: error.description;
        done = YES;
    }];
    until(8, ^{ return done; });
    return [result description];
}
static NSString *act(WKWebView *view, const char *action, const char *json) {
    static long last;
    long key = ++last;
    otto_browser_act((__bridge void *)view, action, json, (void *)key);
    until(8, ^BOOL { return replies[@(key)] != nil; });
    return replies[@(key)];
}
static NSDictionary *event(NSString *kind) {
    for (NSDictionary *e in events.reverseObjectEnumerator) if ([e[@"kind"] isEqual:kind]) return e;
    return nil;
}
static BOOL eventually(NSString *kind, double seconds) { return until(seconds, ^BOOL { return event(kind) != nil; }); }
static void go(WKWebView *view, NSString *url) {
    [events removeAllObjects];
    [view loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:url]]];
}
static BOOL title(WKWebView *view, NSString *expected) {
    return until(8, ^BOOL { return [view.title isEqual:expected] && !view.loading; });
}
static BOOL sheet(double seconds) { return until(seconds, ^BOOL { return win.attachedSheet != nil; }); }
static id inSheet(BOOL (^match)(NSView *)) {
    NSMutableArray<NSView *> *queue = [@[win.attachedSheet.contentView] mutableCopy];
    while (queue.count) {
        NSView *view = queue.firstObject;
        [queue removeObjectAtIndex:0];
        if (match(view)) return view;
        [queue addObjectsFromArray:view.subviews];
    }
    return nil;
}
static void press(NSString *name) {
    [(NSButton *)inSheet(^BOOL(NSView *v) { return [v isKindOfClass:NSButton.class] && [((NSButton *)v).title isEqual:name]; }) performClick:nil];
}
static NSTextField *field(Class kind) {
    return inSheet(^BOOL(NSView *v) { return [v isMemberOfClass:kind] && ((NSTextField *)v).editable; });
}
static NSEvent *key(NSString *text, unsigned short code, NSEventModifierFlags flags) {
    return [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:flags timestamp:0
                        windowNumber:win.windowNumber context:nil characters:text charactersIgnoringModifiers:text
                           isARepeat:NO keyCode:code];
}
static void put(NSString *path, NSString *text, BOOL atomically) {
    [text writeToFile:path atomically:atomically encoding:NSUTF8StringEncoding error:nil];
}
static WKWebView *tab(const char *label) {
    WKWebView *view = make(nil);
    otto_browser_install((__bridge void *)view, label, 0, true, false, NULL, NULL);
    return view;
}
static WKWebView *local(const char *label, NSString *file, NSString *folder) {
    WKWebView *view = make(nil);
    [events removeAllObjects];
    otto_browser_install((__bridge void *)view, label, 1, true, false, file.fileSystemRepresentation, folder.fileSystemRepresentation);
    return view;
}
static void drop(WKWebView *view) {
    otto_browser_detach((__bridge void *)view);
    [view removeFromSuperview];
}

#pragma mark - The checks

static void loadingAndIsolation(WKWebView *view) {
    go(view, Web);
    ok(title(view, @"home"), @"a page loads");
    ok(eventually(@"icon", 3) && [event(@"icon")[@"icon"] hasPrefix:@"data:image/png"], @"its icon arrives as capped bytes");
    settle(1);
    ok([event(@"state")[@"url"] hasPrefix:Web] && [event(@"state")[@"security"] isEqual:@"insecure"], @"state names the address and that it is not encrypted");
    ok([js(view, @"typeof window.webkit?.messageHandlers?.ottoTyped") isEqual:@"undefined"], @"the page sees no message handler");
    ok([js(view, @"typeof window.ottoTyped") isEqual:@"undefined"], @"the page sees no Otto script");
    js(view, @"location.href='file:///etc/hosts';1");
    settle(1);
    ok([view.URL.scheme isEqual:@"http"], @"a web page cannot move a tab to file:");
}

static NSWindow *popupWindow(void) {
    for (NSWindow *each in NSApp.windows) if (each.visible && each != win && each.titlebarAccessoryViewControllers.count) return each;
    return nil;
}
/// The parts of the address bar that show, from its start.
static NSArray<NSTextField *> *popupParts(void) {
    NSMutableArray *parts = [NSMutableArray new];
    NSStackView *bar = (NSStackView *)popupWindow().titlebarAccessoryViewControllers.firstObject.view;
    [bar layoutSubtreeIfNeeded];
    for (NSView *each in bar.arrangedSubviews) if ([each isKindOfClass:NSTextField.class] && !each.hidden) [parts addObject:each];
    return parts;
}
static NSString *popupAddress(void) {
    return [[popupParts() valueForKey:@"stringValue"] componentsJoinedByString:@""];
}
/// The address bar of the pop-up as it is painted.
static NSData *popupPainted(void) {
    NSView *bar = popupWindow().titlebarAccessoryViewControllers.firstObject.view;
    [bar layoutSubtreeIfNeeded];
    NSBitmapImageRep *bits = [bar bitmapImageRepForCachingDisplayInRect:bar.bounds];
    [bar cacheDisplayInRect:bar.bounds toBitmapImageRep:bits];
    return [bits representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
}
static WKWebView *popupPage(void) {
    for (NSView *each in popupWindow().contentView.subviews) if ([each isKindOfClass:WKWebView.class]) return (WKWebView *)each;
    return nil;
}
static BOOL noPopup(void) { return until(4, ^BOOL { return popupWindow() == nil; }); }

/// Whether anything a tab reported, or its suspension, ever named `text`.
static BOOL named(const char *label, NSString *text) {
    for (NSDictionary *e in events) {
        if ([e[@"label"] isEqual:@(label)] && [@[@"state", @"committed", @"stayed"] containsObject:e[@"kind"]] && [e[@"url"] containsString:text]) return YES;
    }
    return NO;
}

/// The address shown is the page on screen, whatever the page asks for next.
/// "localhost" is another site than 127.0.0.1, and /slow does not answer.
static void addresses(WKWebView *view) {
    go(view, [Web stringByAppendingString:@"/spoof"]);
    title(view, @"spoof");
    settle(0.5);
    address = nil;
    js(view, @"window.t=setInterval(go,150);1");
    settle(3);
    ok(!named("tab", @"localhost") && ![address containsString:@"localhost"], @"a page that keeps leaving for a slow site keeps its own address");
    ok([event(@"state")[@"url"] hasSuffix:@"/spoof"], @"which stays its own");
    js(view, @"clearInterval(t);go();1");
    settle(0.5);
    ok([event(@"state")[@"loading"] boolValue], @"the pending page shows as loading");
    js(view, @"window.stop();1");
    settle(1);
    ok(!named("tab", @"localhost") && [event(@"state")[@"url"] hasSuffix:@"/spoof"] && ![event(@"state")[@"loading"] boolValue], @"window.stop() leaves the page's own address");
    js(view, @"history.pushState(null,'','/spoof/deeper');1");
    settle(0.5);
    ok([event(@"state")[@"url"] hasSuffix:@"/spoof/deeper"] && [address hasSuffix:@"/spoof/deeper"], @"a step inside the page still moves it");
    js(view, @"history.pushState(null,'','/spoof/last');go();1");
    settle(0.5);
    ok([event(@"state")[@"url"] hasSuffix:@"/spoof/last"], @"also with another page pending");
    js(view, @"window.stop();1");

    js(view, @"window.w=window.open('/spoof','x','width=400,height=400');1");
    until(5, ^BOOL { return [popupPage().title isEqual:@"spoof"]; });
    js(popupPage(), @"window.t=setInterval(go,150);1");
    __block BOOL lied = NO;
    until(3, ^BOOL { lied = lied || [popupAddress() containsString:@"localhost"]; return lied; });
    ok(!lied && [popupAddress() containsString:@"127.0.0.1:38471/spoof"], @"a pop-up that keeps leaving keeps its own address too");
    js(popupPage(), @"clearInterval(t);go();window.stop();1");
    settle(1);
    ok([popupAddress() containsString:@"127.0.0.1:38471/spoof"], @"and after window.stop()");
    js(view, @"w.close();1");
    noPopup();

    js(view, @"window.w=window.open('http://localhost:38471/slow','y','width=400,height=400');1");
    lied = NO;
    until(1.5, ^BOOL { lied = lied || [popupAddress() containsString:@"localhost"]; return lied; });
    ok(!lied, @"a pop-up on its way to a slow site does not show its address");
    ok([popupAddress() containsString:@"Loading"] && [popupAddress() containsString:@"127.0.0.1:38471"], @"but that it loads, and who opened it");
    js(view, @"w.document.write('<title>fake</title>Sign in');1");
    until(2, ^BOOL { lied = lied || [popupAddress() containsString:@"localhost"]; return lied; });
    ok(!lied && [popupPage().title isEqual:@"fake"], @"nor once its opener writes a page into it");
    js(view, @"w.close();1");
    noPopup();

    [events removeAllObjects];
    adoptedFrom = nil;
    js(view, @"window.w=window.open('http://localhost:38471/slow');1");
    ok(adopted && [adoptedFrom isEqual:@"127.0.0.1:38471"], @"a tab a page opened names its opener, not the address asked for");
    js(view, @"w.document.write('<title>fake</title>Sign in');1");
    ok(until(3, ^BOOL { return [adopted.title isEqual:@"fake"]; }), @"its opener can write into it");
    settle(1);
    ok(!named("adopted", @"localhost"), @"and it never shows that address");
    js(view, @"w.stop();1");
    settle(1);
    ok(!named("adopted", @"localhost"), @"nor when loading stops");
    drop(adopted);
    adopted = nil;

    WKWebView *first = tab("first");
    go(first, @"http://localhost:38471/slow");
    settle(0.7);
    ok(!named("first", @"localhost"), @"a new tab has no address until its first page is here");
    act(first, "stop", "null");
    ok(until(3, ^BOOL { return [event(@"error")[@"reason"] isEqual:@"stopped"]; }) && !event(@"stayed"), @"stopped before that, it says so");
    drop(first);

    go(view, [Web stringByAppendingString:@"/links"]);
    title(view, @"links");
    settle(0.5);
    downloaded = address = nil;
    js(view, @"document.getElementById('file').click();1");
    until(6, ^BOOL { return downloaded != nil; });
    settle(1);
    ok(downloaded && !named("tab", @"file.zip") && ![address containsString:@"file.zip"] && [event(@"state")[@"url"] hasSuffix:@"/links"], @"a download link leaves the page's address alone");
    ok([event(@"stayed")[@"url"] hasSuffix:@"/links"], @"and says that the page stayed");
    js(view, @"document.getElementById('nothing').click();1");
    settle(1.5);
    ok(!named("tab", @"/204") && [event(@"state")[@"url"] hasSuffix:@"/links"] && ![event(@"state")[@"loading"] boolValue], @"so does an answer without content");
    view.hidden = YES;
    NSString *asleep = act(view, "suspend", "null");
    ok([asleep containsString:@"links"] && ![asleep containsString:@"204"], @"and it sleeps at that address");
    view.hidden = NO;
    downloaded = nil;

    go(view, [Web stringByAppendingString:@"/title"]);
    ok(until(4, ^BOOL { return [event(@"state")[@"title"] hasPrefix:@"bad "] && ![event(@"state")[@"loading"] boolValue]; }) && !event(@"unreadable"), @"a broken title does not lose the page's state");
}

/// Opens a narrow pop-up at `url` and returns its painted address bar.
static NSData *painted(WKWebView *view, NSString *url, NSString *name) {
    js(view, [NSString stringWithFormat:@"window.w=window.open('%@','x','width=360,height=400');1", url]);
    until(6, ^BOOL { return [popupPage().title isEqual:@"child"] && !popupPage().loading; });
    settle(0.3);
    NSData *picture = popupPainted();
    if (getenv("SHOTS")) [picture writeToFile:[@(getenv("SHOTS")) stringByAppendingPathComponent:name] atomically:YES];
    return picture;
}
static void shut(WKWebView *view) { js(view, @"w.close();1"); noPopup(); }

/// What a page can put into its own address to look like another site.
static void disguises(WKWebView *view) {
    NSString *lie = @"http://accounts.google.com@127.0.0.1:38471/child", *both = @"http://sam:hunter2@127.0.0.1:38471/child";
    for (NSString *url in @[lie, both]) {
        go(view, Web);
        title(view, @"home");
        address = nil;
        go(view, url);
        title(view, @"child");
        settle(0.5);
        ok([address isEqual:@"http://127.0.0.1:38471/child"] && [event(@"state")[@"url"] isEqual:address] && [event(@"committed")[@"url"] isEqual:address], @"a user name in front of the host is not part of the address shown");
    }
    ok(!named("tab", @"google") && !named("tab", @"hunter2"), @"nor is a password");
    view.hidden = YES;
    ok(![act(view, "suspend", "null") containsString:@"hunter2"], @"also when it sleeps");
    view.hidden = NO;
    go(view, @"http://accounts.google.com:hunter2@127.0.0.1:38479/");
    ok(eventually(@"error", 8) && [event(@"error")[@"url"] isEqual:@"http://127.0.0.1:38479/"], @"nor of an address that failed");
    WKWebView *first = tab("first");
    go(first, @"http://sam:hunter2@localhost:38471/slow");
    settle(0.7);
    act(first, "stop", "null");
    ok(until(3, ^BOOL { return event(@"error") != nil; }) && [event(@"error")[@"url"] isEqual:@"http://localhost:38471/slow"], @"nor of one that was stopped");
    drop(first);

    go(view, Web);
    title(view, @"home");
    NSString *start = @"accounts.google.com.signin.oauth.consent.session.and.much.more.to.push.it", *path = @"/child";
    NSString *(^at)(NSString *, NSString *) = ^(NSString *from, NSString *owner) { return [NSString stringWithFormat:@"http://%@.%@.localhost:38471%@", from, owner, path]; };
    NSData *evil = painted(view, at(start, @"evil"), @"long-host.png");
    BOOL loaded = [popupPage().title isEqual:@"child"];
    NSTextField *host = popupParts().count > 1 ? popupParts()[1] : nil;
    ok(loaded && [host.stringValue hasSuffix:@".evil.localhost:38471"] && [popupAddress() hasPrefix:@"http://"], @"a pop-up names its whole host");
    ok(NSMaxX(host.frame) <= 360, @"inside its window");
    shut(view);
    NSData *good = painted(view, at(start, @"good"), @"long-host-2.png");
    shut(view);
    NSData *other = painted(view, at([start stringByReplacingOccurrencesOfString:@"accounts.google" withString:@"payments.apples"], @"evil"), @"long-host-3.png");
    shut(view);
    ok(loaded && ![evil isEqual:good], @"a host too long for a narrow pop-up still shows whose it is");
    ok(loaded && [evil isEqual:other], @"what is cut is its start");
    painted(view, @"http://sam:hunter2@127.0.0.1:38471/child", @"user.png");
    ok([popupAddress() isEqual:@"http://127.0.0.1:38471/child"] && ![popupParts().lastObject.toolTip containsString:@"hunter2"], @"a pop-up leaves the user name out too");
    // A step inside the page: any path, without a server that knows it.
    js(popupPage(), @"history.pushState(null,'','/%0Ahttps:accounts.google.com/%E2%80%AEsignin');1");
    settle(0.5);
    ok([popupAddress() isEqual:@"http://127.0.0.1:38471/%0Ahttps:accounts.google.com/%E2%80%AEsignin"], @"its path is shown as it is encoded, on one line");
    js(popupPage(), @"document.title='Sign in\u2028\u202Ehttps://accounts.google.com';1");
    settle(0.5);
    ok([popupWindow().title isEqual:@"Sign in https://accounts.google.com"], @"and so is its title");
    shut(view);
}

static void popups(WKWebView *view) {
    js(view, @"window.w=window.open('/child','x','width=400,height=400');1");
    ok(until(5, ^BOOL { return [js(view, @"window.msg") isEqual:@"hi true"]; }), @"a sized pop-up keeps its opener and can message it");
    ok([popupAddress() isEqual:@"http://127.0.0.1:38471/child"], @"its window shows the address that loaded");
    ok([act(view, "suspend", "null") containsString:@"visible"], @"a visible tab is not suspended");
    view.hidden = YES;
    ok([act(view, "suspend", "null") containsString:@"linked"], @"nor one with an open pop-up");
    view.hidden = NO;
    js(view, @"w.close();1");
    ok(until(4, ^BOOL {
        for (NSWindow *each in NSApp.windows) if (each.visible && each != win) return NO;
        return YES;
    }), @"the pop-up closes itself");

    js(view, @"window.msg='';window.w=window.open();1");
    ok(adopted != nil, @"window.open() without a size becomes a tab");
    js(view, @"w.location='/child';1");
    ok(title(adopted, @"child") && [js(adopted, @"String(!!window.opener)") isEqual:@"true"], @"that tab keeps its opener");
    [events removeAllObjects];
    js(adopted, @"window.close();1");
    ok(eventually(@"closed", 3), @"and reports when it closes itself");
    drop(adopted);
    adopted = nil;

    go(view, [Web stringByAppendingString:@"/auto"]);
    title(view, @"auto");
    ok([js(view, @"window.r") isEqual:@"null"] && !adopted, @"a pop-up nobody clicked for is blocked");
}

static void questions(WKWebView *view) {
    go(view, Web);
    title(view, @"home");
    view.hidden = YES;
    [view evaluateJavaScript:@"window.c=confirm('Sure?')" completionHandler:nil];
    settle(1);
    ok(!win.attachedSheet, @"a dialog of a hidden tab waits");
    view.hidden = NO;
    otto_browser_shown((__bridge void *)view);
    ok(sheet(3), @"it shows with its tab");
    press(@"OK");
    ok(until(3, ^BOOL { return !win.attachedSheet; }) && [js(view, @"String(window.c)") isEqual:@"true"], @"and gets the person's answer");

    go(view, [Web stringByAppendingString:@"/auth"]);
    ok(sheet(5), @"HTTP sign-in asks");
    field(NSTextField.class).stringValue = @"sam";
    field(NSSecureTextField.class).stringValue = @"pw";
    press(@"Sign In");
    ok(title(view, @"in"), @"and signs in");

    js(view, @"window.print();1");
    ok(sheet(4), @"window.print() opens the print sheet");
    if (win.attachedSheet) [win endSheet:win.attachedSheet returnCode:NSModalResponseCancel];
    settle(1);
    js(view, @"const u=document.createElement('input');u.type='file';u.id='up';document.body.append(u);u.click();1");
    ok(until(4, ^BOOL { return [win.attachedSheet isKindOfClass:NSOpenPanel.class]; }), @"an upload opens the file chooser");
    if ([win.attachedSheet isKindOfClass:NSSavePanel.class]) [(NSSavePanel *)win.attachedSheet cancel:nil];
    settle(1);
}

static void errors(WKWebView *view) {
    go(view, Secure);
    ok(eventually(@"error", 8) && [event(@"error")[@"reason"] isEqual:@"certificate"] && [event(@"error")[@"proceed"] boolValue], @"an untrusted certificate stops the page");
    ok([js(view, @"document.title") length] == 0 || ![view.title isEqual:@"home"], @"nothing of it is shown");
    [events removeAllObjects];
    ok([act(view, "proceed", "null") isEqual:@"true"] && title(view, @"home"), @"the person can go on");
    settle(1);
    ok([event(@"state")[@"security"] isEqual:@"exception"], @"and the tab keeps saying so");

    go(view, @"http://127.0.0.1:38479/");
    ok(eventually(@"error", 8) && [event(@"error")[@"reason"] isEqual:@"refused"], @"a refused connection");
    go(view, @"http://nope.invalid/");
    ok(eventually(@"error", 15) && [event(@"error")[@"reason"] isEqual:@"dns"], @"an unknown host");
    ok([act(view, "proceed", "null") isEqual:@"false"], @"no way past other errors");
}

static void downloads(WKWebView *view) {
    go(view, [Web stringByAppendingString:@"/report"]);
    ok(until(6, ^BOOL { return downloaded != nil; }) && [event(@"download")[@"state"] isEqual:@"done"]
           && [NSFileManager.defaultManager fileExistsAtPath:downloaded], @"an attachment is saved");
    downloaded = nil;
    go(view, [Web stringByAppendingString:@"/file.zip"]);
    ok(until(6, ^BOOL { return downloaded != nil; }), @"a type WebKit cannot show is saved");

    go(view, Web);
    title(view, @"home");
    saves = 0;
    js(view, @"for (const n of [1, 2]) { const a=document.createElement('a'); a.href='/drip.bin?'+n; a.download='same.bin'; document.body.append(a); a.click(); }1");
    until(8, ^BOOL { return saves == 2; });
    NSUInteger whole = 0;
    for (NSString *name in [NSFileManager.defaultManager contentsOfDirectoryAtPath:out error:nil]) {
        if ([name hasSuffix:@"same.bin"] && [[NSFileManager.defaultManager attributesOfItemAtPath:[out stringByAppendingPathComponent:name] error:nil] fileSize] == 40000) whole++;
    }
    ok(saves == 2 && whole == 2, @"two downloads of one name at once are two whole files");
    ok(reserved.count == 0, @"and their names are free again");
}

static void tools(WKWebView *view) {
    go(view, [Web stringByAppendingString:@"/tall"]);
    title(view, @"tall");
    ok([act(view, "find", "{\"text\":\"needle\"}") containsString:@"true"], @"find: a hit");
    ok([act(view, "find", "{\"text\":\"zzz\"}") containsString:@"false"], @"find: a miss");
    act(view, "zoom", "1.5");
    ok(view.pageZoom == 1.5, @"zoom");
    act(view, "zoom", "1");
    ok([act(view, "zoom", "99") hasPrefix:@"ERR"], @"zoom has limits");
    NSDate *start = [NSDate date];
    NSString *picture = act(view, "snapshot", "null");
    ok([picture containsString:@"data:image\\/jpeg;base64,\\/9j"] || [picture containsString:@"data:image/jpeg;base64,/9j"],
       [NSString stringWithFormat:@"a picture of the page (%lu KB, %.0f ms)", picture.length / 1024, -start.timeIntervalSinceNow * 1000]);
    [win makeFirstResponder:view];
    ok(otto_browser_key((__bridge void *)key(@"f", 3, NSEventModifierFlagCommand)) && [event(@"chord")[@"chord"] isEqual:@"find"], @"command-F inside a page reaches Otto");
    [win makeFirstResponder:nil];
    ok(!otto_browser_key((__bridge void *)key(@"f", 3, NSEventModifierFlagCommand)), @"keys outside a page are left alone");
}

static void typeInto(WKWebView *view, NSString *into) {
    js(view, [NSString stringWithFormat:@"document.getElementById('%@').focus();1", into]);
    [win makeFirstResponder:view];
    [view keyDown:key(@"q", 12, 0)];
    settle(0.7);
}
static NSString *slept(WKWebView *view) {
    view.hidden = YES;
    NSString *answer = act(view, "suspend", "null");
    view.hidden = NO;
    return answer;
}
static void typing(WKWebView *view) {
    go(view, [Web stringByAppendingString:@"/react"]);
    title(view, @"react");
    typeInto(view, @"i");
    ok([js(view, @"i.value === 'q' && i.defaultValue === 'q'") boolValue] && [slept(view) containsString:@"typed"], @"typed text a framework copies into the attribute still counts");
    js(view, @"i.remove();1");
    ok([slept(view) containsString:@"typed"], @"also when its field is gone without being sent");

    go(view, [Web stringByAppendingString:@"/react"]);
    title(view, @"react");
    typeInto(view, @"e");
    ok([js(view, @"e.textContent") isEqual:@"q"] && [slept(view) containsString:@"typed"], @"so does text in an editable area");

    go(view, [Web stringByAppendingString:@"/editor"]);
    title(view, @"editor");
    typeInto(view, @"i");
    ok([js(view, @"i.value") isEqual:@""] && [slept(view) containsString:@"typed"], @"and text an editor took out of its field");

    go(view, [Web stringByAppendingString:@"/react"]);
    title(view, @"react");
    js(view, @"i.value='by the page';i.dispatchEvent(new InputEvent('input',{bubbles:true}));1");
    settle(0.5);
    view.hidden = YES;
    ok([act(view, "suspend", "null") containsString:@"\"suspended\":true"], @"what the page wrote itself does not");
    view.hidden = NO;
}

static void strike(WKWebView *view, NSString *text, unsigned short code) {
    [win makeFirstResponder:view];
    [view keyDown:key(text, code, 0)];
    settle(0.7);
}
/// Pages that take keys without a text field, and one that never answers.
static void bareKeys(WKWebView *view) {
    go(view, [Web stringByAppendingString:@"/canvas"]);
    title(view, @"canvas");
    strike(view, @" ", 49);
    ok([js(view, @"drawn") isEqual:@" "] && [slept(view) containsString:@"\"suspended\":true"], @"a space that only scrolls is not typed text");
    strike(view, @"q", 12);
    ok([js(view, @"drawn") isEqual:@" q"] && [slept(view) containsString:@"typed"], @"a character typed into a page without a field is");
    go(view, [Web stringByAppendingString:@"/canvas"]);
    title(view, @"canvas");
    js(view, @"addEventListener('keydown', e => e.preventDefault());1");
    strike(view, @" ", 49);
    ok([slept(view) containsString:@"typed"], @"and so is a space the page took");
    go(view, [Web stringByAppendingString:@"/canvas"]);
    title(view, @"canvas");
    js(view, @"dispatchEvent(new KeyboardEvent('keydown',{key:'q',bubbles:true}));1");
    settle(0.5);
    ok([slept(view) containsString:@"\"suspended\":true"], @"a key the page made up is not");

    WKWebView *stuck = tab("stuck");
    go(stuck, [Web stringByAppendingString:@"/busy"]);
    title(stuck, @"busy");
    js(stuck, @"spin();1");
    settle(0.5);
    stuck.hidden = YES;
    NSDate *start = [NSDate date];
    NSString *answer = act(stuck, "suspend", "null");
    ok([answer containsString:@"\"suspended\":false"] && [answer containsString:@"busy"] && -start.timeIntervalSinceNow < 5, @"a page caught in a loop is left loaded within seconds");
    ok([slept(view) containsString:@"\"suspended\":true"], @"and the next tab can sleep");
    drop(stuck);
}

static void suspension(WKWebView *view) {
    js(view, @"document.getElementById('i').focus();1");
    [win makeFirstResponder:view];
    [view keyDown:key(@"q", 12, 0)];
    settle(1);
    view.hidden = YES;
    ok([act(view, "suspend", "null") containsString:@"typed"], @"a tab with typed text is not suspended");
    view.hidden = NO;
    js(view, @"onbeforeunload=e=>{e.preventDefault();return 'x'};1");
    js(view, @"location.href='/child';1");
    BOOL asked = sheet(3);
    ok(asked, @"leaving a page with changes asks");
    if (asked) { press(@"Stay"); settle(1); }
    ok([view.URL.path isEqual:@"/tall"], @"and Stay stays");
    js(view, @"onbeforeunload=null;document.getElementById('i').value='';window.scrollTo(0,2400);1");
    settle(1);
    view.hidden = YES;
    ok([act(view, "suspend", "null") containsString:@"\"suspended\":true"], @"an idle hidden tab is suspended");
    drop(view);

    view = tab("tab");
    ok(otto_browser_restore((__bridge void *)view, "tab"), @"its state was kept");
    ok(title(view, @"tall") && until(4, ^BOOL { return [js(view, @"scrollY") intValue] == 2400; }), @"address and scroll come back");
    drop(view);
}

static void localPages(void) {
    NSFileManager *files = NSFileManager.defaultManager;
    NSString *folder = [out stringByAppendingPathComponent:@"site"];
    NSString *page = [folder stringByAppendingPathComponent:@"index.html"];
    [files createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:nil error:nil];
    put([out stringByAppendingPathComponent:@"secret.txt"], @"SECRET", YES);
    put([folder stringByAppendingPathComponent:@"d.json"], @"{\"n\":7}", YES);
    put([folder stringByAppendingPathComponent:@"m.js"], @"window.mod=1", YES);
    put(page, @"<title>one</title><body style='height:5000px'><script src=m.js></script>", YES);

    WKWebView *view = local("file", page, folder);
    ok(title(view, @"one") && [js(view, @"window.mod") intValue] == 1, @"a local page runs its scripts");
    ok([jsAsync(view, @"return (await (await fetch('d.json')).json()).n") isEqual:@"7"], @"it reads a file beside it");
    ok(![jsAsync(view, @"return (await (await fetch('../secret.txt')).text())") isEqual:@"SECRET"], @"but none outside its folder");
    ok([jsAsync(view, [NSString stringWithFormat:@"return (await fetch('%@/',{mode:'no-cors'})).type", Web]) isEqual:@"opaque"], @"it may use the network");
    js(view, @"location.href='../secret.txt';1");
    settle(1);
    ok([view.title isEqual:@"one"] && event(@"outside"), @"it cannot move to a file outside its folder");
    js(view, [NSString stringWithFormat:@"location.href='%@/';1", Web]);
    settle(1);
    ok(view.URL.fileURL && event(@"open"), @"a web link opens a web tab instead");
    js(view, @"window.scrollTo(0,900);1");
    settle(1);
    put(page, @"<title>two</title><body style='height:5000px'>", YES);
    ok(title(view, @"two"), @"a replaced file reloads");
    ok(until(3, ^BOOL { return [js(view, @"scrollY") intValue] == 900; }), @"at the same scroll position");
    put(page, @"<title>three</title>", NO);
    ok(title(view, @"three"), @"a file written in place reloads");
    [files removeItemAtPath:page error:nil];
    ok(eventually(@"missing", 3), @"a file that goes away is reported");
    put(page, @"<title>four</title>", YES);
    ok(title(view, @"four"), @"and shows again when it returns");
    drop(view);

    put(page, @"<title>solo</title>", YES);
    view = local("solo", page, nil);
    ok(title(view, @"solo"), @"a page allowed only itself loads");
    ok(![jsAsync(view, @"return (await (await fetch('d.json')).json()).n") isEqual:@"7"], @"and cannot read the files beside it");
    put(page, @"<title>solo2</title>", YES);
    ok(title(view, @"solo2"), @"it still follows its file");
    drop(view);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2) { fprintf(stderr, "usage: browser_page <empty output folder>\n"); return 2; }
        out = @(argv[1]);
        [NSApplication sharedApplication];
        NSApp.activationPolicy = NSApplicationActivationPolicyAccessory;
        [NSApp finishLaunching];
        events = [NSMutableArray new];
        replies = [NSMutableDictionary new];
        reserved = [NSMutableSet new];
        win = [[NSWindow alloc] initWithContentRect:NSMakeRect(40, 40, 700, 500) styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        win.releasedWhenClosed = NO;
        [win orderBack:nil];

        WKWebView *view = tab("tab");
        loadingAndIsolation(view);
        popups(view);
        addresses(view);
        disguises(view);
        questions(view);
        errors(view);
        downloads(view);
        typing(view);
        bareKeys(view);
        tools(view);
        suspension(view);
        localPages();
        printf("%d failed\n", failures);
    }
    return failures ? 1 : 0;
}
