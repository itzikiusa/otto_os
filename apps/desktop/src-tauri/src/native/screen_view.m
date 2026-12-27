// The viewing Mac: decodes the other Mac's pictures, draws them in a view
// placed over the page, as browser tabs are, and sends mouse and keyboard back.
//
// Decoding and drawing have a serial queue each. Everything else is on the main
// thread, which never waits for either of them.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <VideoToolbox/VideoToolbox.h>
#import <os/lock.h>
#import <stdatomic.h>
#import <time.h>
#import "screen.h"

static const uint64_t Second = 1000000000ull;
static const uint64_t Millisecond = 1000000ull;
// After this long the other Mac has answered a switch, whatever it shows.
static const uint64_t SwitchTime = 1500 * Millisecond;
static const NSUInteger KeptPictures = 12;
static const double KeptPixels = 100e6; // about 150 MB, six 5K screens
static const int32_t LargestSide = 8192; // screen_host.m never sends more

// Implemented in screen_host.m.
@interface OttoClip : NSObject
- (instancetype)initWithSend:(void (^)(NSString *text))send inFront:(BOOL (^)(void))inFront;
- (void)turn:(BOOL)on existing:(BOOL)existing;
- (void)put:(NSString *)text;
@end

// Shows the last picture of this target at once, until its own ones arrive.
void otto_view_target(uint64_t view, const char *target);

static uint64_t now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }
static void guarded(dispatch_block_t work) {
    @try { work(); }
    @catch (NSException *e) { NSLog(@"screen view: %@", e.name); }
}
static void run_on(dispatch_queue_t queue, dispatch_block_t work) {
    dispatch_async(queue, ^{ guarded(work); });
}
static dispatch_queue_t serial(const char *name) {
    return dispatch_queue_create(name, dispatch_queue_attr_make_with_qos_class(
        dispatch_queue_attr_make_with_autorelease_frequency(DISPATCH_QUEUE_SERIAL, DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM),
        QOS_CLASS_USER_INTERACTIVE, 0));
}

#pragma mark - Metal, shared by all views

static id<MTLDevice> gpu(void) {
    static id<MTLDevice> device;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ device = MTLCreateSystemDefaultDevice(); });
    return device;
}
static id<MTLCommandQueue> commands(void) {
    static id<MTLCommandQueue> queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ queue = [gpu() newCommandQueue]; });
    return queue;
}
// Compiled at the first use, on a drawing queue: it takes a moment.
static id<MTLRenderPipelineState> pipeline(void) {
    static id<MTLRenderPipelineState> state;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSString *source = @"#include <metal_stdlib>\n"
            "using namespace metal;\n"
            "struct V { float4 p [[position]]; float2 t; };\n"
            // r: half the size of the picture and its middle, in clip space.
            "vertex V vs(uint i [[vertex_id]], constant float4 &r [[buffer(0)]]) {\n"
            "  float2 q = float2(i & 1, i >> 1); V o;\n"
            "  o.p = float4((q * 2 - 1) * r.xy + r.zw, 0, 1); o.t = float2(q.x, 1 - q.y); return o; }\n"
            // BT.709, video range.
            "fragment float4 fs(V v [[stage_in]], texture2d<float> y [[texture(0)]], texture2d<float> c [[texture(1)]]) {\n"
            "  constexpr sampler s(filter::linear);\n"
            "  float l = (y.sample(s, v.t).r * 255 - 16) / 219; float2 k = (c.sample(s, v.t).rg * 255 - 128) / 224;\n"
            "  return float4(saturate(float3(l + 1.5748 * k.y, l - 0.1873 * k.x - 0.4681 * k.y, l + 1.8556 * k.x)), 1); }\n";
        NSError *error = nil;
        id<MTLLibrary> library = [gpu() newLibraryWithSource:source options:nil error:&error];
        MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
        d.vertexFunction = [library newFunctionWithName:@"vs"];
        d.fragmentFunction = [library newFunctionWithName:@"fs"];
        d.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
        if (d.vertexFunction && d.fragmentFunction) state = [gpu() newRenderPipelineStateWithDescriptor:d error:&error];
        if (!state) NSLog(@"screen view: no drawing: %@", error.localizedDescription);
    });
    return state;
}

#pragma mark - A decoded picture

@interface OttoPicture : NSObject
@property(readonly) CVPixelBufferRef pixels;
@property(readonly) uint32_t number;
@property(readonly) uint64_t decoded;
@property(readonly, copy) NSString *target;
@property BOOL again; // shown before: not reported a second time
@property uint32_t step; // and aimed: see make_tag in screen_host.m
@property BOOL aimed;
- (instancetype)initWithPixels:(CVPixelBufferRef)pixels number:(uint32_t)number target:(NSString *)target;
- (CGSize)size;
@end
@implementation OttoPicture
- (instancetype)initWithPixels:(CVPixelBufferRef)pixels number:(uint32_t)number target:(NSString *)target {
    if ((self = [super init])) {
        _pixels = CVPixelBufferRetain(pixels);
        _number = number;
        _target = [target copy];
        _decoded = now_ns();
    }
    return self;
}
- (void)dealloc { CVPixelBufferRelease(_pixels); }
- (CGSize)size { return CGSizeMake(CVPixelBufferGetWidth(_pixels), CVPixelBufferGetHeight(_pixels)); }
@end

#pragma mark - The line over a dimmed picture

@interface OttoShade : NSView
@property(copy) NSString *text;
- (void)drawLineIn:(NSRect)bounds;
@end
@implementation OttoShade
- (BOOL)isFlipped { return YES; }
- (NSView *)hitTest:(__unused NSPoint)point { return nil; }
- (NSDictionary *)style {
    NSMutableParagraphStyle *centred = [NSMutableParagraphStyle new];
    centred.alignment = NSTextAlignmentCenter;
    return @{NSFontAttributeName: [NSFont systemFontOfSize:15 weight:NSFontWeightSemibold],
        NSForegroundColorAttributeName: NSColor.whiteColor, NSParagraphStyleAttributeName: centred};
}
- (void)drawLineIn:(NSRect)bounds {
    [[NSColor colorWithWhite:0 alpha:0.6] setFill];
    NSRectFillUsingOperation(bounds, NSCompositingOperationSourceOver);
    CGFloat width = MIN(bounds.size.width - 48, 520);
    if (width < 40 || !self.text.length) return;
    NSStringDrawingOptions options = NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading;
    NSRect needed = [self.text boundingRectWithSize:NSMakeSize(width, bounds.size.height) options:options attributes:self.style];
    [self.text drawWithRect:NSMakeRect(NSMidX(bounds) - width / 2, NSMidY(bounds) - needed.size.height / 2, width, ceil(needed.size.height))
        options:options attributes:self.style];
}
- (void)drawRect:(__unused NSRect)dirty { [self drawLineIn:self.bounds]; }
- (BOOL)isAccessibilityElement { return YES; }
- (NSAccessibilityRole)accessibilityRole { return NSAccessibilityStaticTextRole; }
- (id)accessibilityValue { return self.text; }
@end

#pragma mark - Keys

// The bits a CGEvent has for each side of the keyboard (IOLLEvent.h).
static const struct { uint16_t code; uint64_t side; uint64_t any; } Modifiers[] = {
    {59, 0x0001, kCGEventFlagMaskControl}, {62, 0x2000, kCGEventFlagMaskControl},
    {56, 0x0002, kCGEventFlagMaskShift}, {60, 0x0004, kCGEventFlagMaskShift},
    {55, 0x0008, kCGEventFlagMaskCommand}, {54, 0x0010, kCGEventFlagMaskCommand},
    {58, 0x0020, kCGEventFlagMaskAlternate}, {61, 0x0040, kCGEventFlagMaskAlternate},
    {63, 0, kCGEventFlagMaskSecondaryFn}, {57, 0, kCGEventFlagMaskAlphaShift},
};
static const uint64_t Sides = 0x207F;

// Control-Command-Q by its letter, as macOS reads it: a key code is a place, and
// the layouts of the two Macs can differ.
static BOOL locks(CGEventRef event) {
    const uint64_t all = kCGEventFlagMaskShift | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate | kCGEventFlagMaskCommand;
    if ((CGEventGetFlags(event) & all) != (kCGEventFlagMaskControl | kCGEventFlagMaskCommand)) return NO;
    NSString *letter = [[NSEvent eventWithCGEvent:event] charactersByApplyingModifiers:NSEventModifierFlagCommand];
    return [letter.lowercaseString isEqual:@"q"];
}
// Shortcuts that stay with this Mac: exactly Control and Option with a key.
static NSString *chord_of(CGEventRef event) {
    const uint64_t all = kCGEventFlagMaskShift | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate | kCGEventFlagMaskCommand;
    if ((CGEventGetFlags(event) & all) != (kCGEventFlagMaskControl | kCGEventFlagMaskAlternate)) return nil;
    int64_t code = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    if (code == 123) return @"previous";
    if (code == 124) return @"next";
    if (code == 53) return @"leave";
    static const int64_t row[] = {18, 19, 20, 21, 23, 22, 26, 28, 25}, pad[] = {83, 84, 85, 86, 87, 88, 89, 91, 92};
    for (int i = 0; i < 9; i++) if (code == row[i] || code == pad[i]) return @(i + 1).stringValue;
    // F by its letter, or by its place on a keyboard without Latin letters.
    NSString *letter = [NSEvent eventWithCGEvent:event].charactersIgnoringModifiers.lowercaseString;
    if ([letter isEqual:@"f"]) return @"fullscreen";
    BOOL latin = letter.length == 1 && [letter characterAtIndex:0] < 0x250;
    return code == 3 && !latin ? @"fullscreen" : nil;
}

// Takes the shortcuts macOS keeps for itself, such as Command-Tab, while a view
// asks for them. On a thread of its own: a slow answer would hold up typing in
// every app.
static CFMachPortRef grab;
static atomic_bool grabbing;
static atomic_int grabWaiting;
static void grabbed(CGEventRef event);
static CGEventRef grab_event(__unused CGEventTapProxy proxy, CGEventType type, CGEventRef event, __unused void *info) {
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        if (atomic_load(&grabbing)) CGEventTapEnable(grab, true);
        return event;
    }
    // Should the main thread hang, the keyboard stays with the person.
    if (!atomic_load(&grabbing) || atomic_load(&grabWaiting) > 40) return event;
    CGEventRef copy = CGEventCreateCopy(event);
    if (!copy) return event;
    atomic_fetch_add(&grabWaiting, 1);
    dispatch_async(dispatch_get_main_queue(), ^{
        atomic_fetch_sub(&grabWaiting, 1);
        guarded(^{ grabbed(copy); });
        CFRelease(copy);
    });
    return NULL;
}
// Main thread. NO without the permission: other keys still work.
static BOOL can_grab(void) {
    if (!AXIsProcessTrusted()) return NO;
    if (!grab) {
        CGEventMask mask = CGEventMaskBit(kCGEventKeyDown) | CGEventMaskBit(kCGEventKeyUp) | CGEventMaskBit(kCGEventFlagsChanged);
        grab = CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap, kCGEventTapOptionDefault, mask, grab_event, NULL);
        CFRunLoopSourceRef source = grab ? CFMachPortCreateRunLoopSource(NULL, grab, 0) : NULL;
        if (source) {
            NSThread *thread = [[NSThread alloc] initWithBlock:^{
                CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
                CFRelease(source);
                CFRunLoopRun();
            }];
            thread.name = @"Otto shortcuts";
            thread.qualityOfService = NSQualityOfServiceUserInteractive;
            [thread start];
        } else if (grab) {
            CFMachPortInvalidate(grab);
            CFRelease(grab);
            grab = NULL;
        }
        if (grab) CGEventTapEnable(grab, false); // until it is wanted
    }
    return grab != NULL;
}
static void set_grab(BOOL wanted) {
    for (int i = 0; i < 2; i++) {
        BOOL now = wanted && can_grab();
        atomic_store(&grabbing, now);
        if (!grab || (!now && !CGEventTapIsEnabled(grab))) return;
        if (!now || !CGEventTapIsEnabled(grab)) CGEventTapEnable(grab, now);
        if (!now || CGEventTapIsEnabled(grab)) return;
        // The permission was taken away and given again: this one stays dead.
        // Its thread ends with it and may still look at it, so it is not freed.
        atomic_store(&grabbing, false);
        CFMachPortInvalidate(grab);
        grab = NULL;
    }
}

#pragma mark - The view

@interface OttoScreenView : NSView
- (instancetype)initWithNumber:(uint64_t)number;
- (void)picture:(uint32_t)picture data:(NSData *)data flags:(uint8_t)flags;
- (void)showTarget:(NSString *)target;
- (void)viewOnly:(BOOL)viewOnly allShortcuts:(BOOL)allShortcuts actual:(BOOL)actual;
- (void)status:(NSString *)text;
- (void)pointer:(NSDictionary *)shape;
- (void)clipboard:(BOOL)on text:(NSString *)text;
- (NSString *)snapshot;
- (void)place:(NSRect)rect;
- (void)close;
- (void)updateGrab;
- (BOOL)key:(CGEventRef)event;
@end

static os_unfair_lock gate = OS_UNFAIR_LOCK_INIT;
static NSMutableDictionary<NSNumber *, OttoScreenView *> *views;
static OttoScreenView *view_of(uint64_t number) {
    os_unfair_lock_lock(&gate);
    OttoScreenView *view = views[@(number)];
    os_unfair_lock_unlock(&gate);
    return view;
}
static OttoScreenView *focused(void) {
    if (!NSApp.active) return nil;
    NSResponder *first = NSApp.keyWindow.firstResponder;
    if (![first isKindOfClass:OttoScreenView.class]) return nil;
    OttoScreenView *view = (OttoScreenView *)first;
    return view.hiddenOrHasHiddenAncestor ? nil : view;
}
static void grabbed(CGEventRef event) { [focused() key:event]; }

@implementation OttoScreenView {
    uint64_t _number;
    dispatch_queue_t _decoding, _drawing;
    atomic_bool _closed, _hidden;

    // decoding
    VTDecompressionSessionRef _decoder;
    CMVideoFormatDescriptionRef _format;
    NSString *_target;               // what the arriving pictures show
    uint32_t _targetStep;
    BOOL _targetAimed;
    BOOL _needsKey;
    uint64_t _askedAt;

    // drawing
    CVMetalTextureCacheRef _textures;

    // under _lock
    os_unfair_lock _lock;
    OttoPicture *_newest, *_shown;
    NSMutableArray<OttoPicture *> *_kept; // the last one of each target, newest last
    NSString *_wanted, *_arriving;
    NSMutableSet<NSString *> *_leaving;
    uint64_t _switchEnds;
    uint32_t _step, _stepBefore;     // the last one that arrived; the one a switch began at
    BOOL _aimed;
    CGPoint _pan;                    // where the pointer is, 0..1
    BOOL _actual;

    // main
    CAMetalLayer *_metal;
    BOOL _viewOnly, _allShortcuts, _grabTold, _grabWorks;
    bool _keys[256], _modifiers[256], _buttons[32];
    float _x, _y;
    NSCursor *_cursor;
    OttoShade *_shade;
    OttoClip *_clip;
    NSMutableArray *_watching;
    id _activity;
    IOPMAssertionID _awake;
    uint64_t _awakeUntil;            // UINT64_MAX while connected
}

- (instancetype)initWithNumber:(uint64_t)number {
    if (!(self = [super initWithFrame:NSZeroRect])) return nil;
    _number = number;
    _lock = OS_UNFAIR_LOCK_INIT;
    _decoding = serial("otto.screen.decode");
    _drawing = serial("otto.screen.draw");
    _kept = [NSMutableArray new];
    _leaving = [NSMutableSet new];
    _watching = [NSMutableArray new];
    _pan = CGPointMake(0.5, 0.5);
    _needsKey = YES;
    CVMetalTextureCacheCreate(NULL, NULL, gpu(), NULL, &_textures);
    // Pictures come and go on time also while another window is in front.
    _activity = [NSProcessInfo.processInfo beginActivityWithOptions:
        NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical reason:@"Otto shows another Mac"];
    _metal = [self surface];
    self.wantsLayer = YES;
    self.layerContentsRedrawPolicy = NSViewLayerContentsRedrawNever;
    run_on(_drawing, ^{ pipeline(); });
    return self;
}
- (void)dealloc {
    if (_decoder) {
        VTDecompressionSessionInvalidate(_decoder);
        CFRelease(_decoder);
    }
    if (_format) CFRelease(_format);
    if (_textures) CFRelease(_textures);
}
- (CALayer *)makeBackingLayer { return _metal; }
- (CAMetalLayer *)surface {
    CAMetalLayer *metal = [CAMetalLayer layer];
    metal.device = gpu();
    metal.pixelFormat = MTLPixelFormatBGRA8Unorm;
    metal.framebufferOnly = YES;
    metal.maximumDrawableCount = 3;
    // Waiting for the display's own rhythm costs up to a whole picture.
    metal.displaySyncEnabled = NO;
    metal.opaque = YES;
    metal.backgroundColor = NSColor.blackColor.CGColor;
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB); // as it was captured
    metal.colorspace = space;
    CGColorSpaceRelease(space);
    return metal;
}
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(__unused NSEvent *)event { return YES; }
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (BOOL)isAccessibilityElement { return YES; }
- (NSAccessibilityRole)accessibilityRole { return NSAccessibilityImageRole; }
- (NSString *)accessibilityLabel { return @"Screen of the other Mac"; }

#pragma mark Place and size

- (void)place:(NSRect)rect {
    NSView *parent = self.superview;
    if (!parent) return;
    if (!parent.flipped) rect.origin.y = parent.bounds.size.height - rect.origin.y - rect.size.height;
    // Whole pixels, or an actual-size picture would be blurred.
    rect = [parent backingAlignedRect:rect options:NSAlignAllEdgesNearest];
    // Between two calls, a window that is resized keeps the top edge in place.
    self.autoresizingMask = parent.flipped ? NSViewMaxYMargin : NSViewMinYMargin;
    if (!NSEqualRects(self.frame, rect)) self.frame = rect;
}
- (void)resize {
    double scale = self.window.backingScaleFactor ?: 2;
    CGSize size = CGSizeMake(MAX(1, round(self.bounds.size.width * scale)), MAX(1, round(self.bounds.size.height * scale)));
    _metal.contentsScale = scale;
    if (!CGSizeEqualToSize(_metal.drawableSize, size)) _metal.drawableSize = size;
    _shade.frame = self.bounds;
    [self redraw];
}
- (void)setFrameSize:(NSSize)size {
    [super setFrameSize:size];
    [self resize];
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self resize];
}
- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    [self forget];
    if (!self.window || atomic_load(&_closed)) { [self letGo]; return; }
    __weak OttoScreenView *weak = self;
    void (^watch)(NSNotificationName, id, BOOL) = ^(NSNotificationName name, id object, BOOL leaves) {
        id token = [NSNotificationCenter.defaultCenter addObserverForName:name object:object queue:nil usingBlock:^(__unused NSNotification *note) {
            guarded(^{
                if (leaves) [weak letGo];
                [weak updateGrab];
                [weak updateAwake];
            });
        }];
        [self->_watching addObject:token];
    };
    watch(NSWindowDidBecomeKeyNotification, self.window, NO);
    watch(NSWindowDidResignKeyNotification, self.window, YES);
    watch(NSApplicationDidBecomeActiveNotification, nil, NO);
    watch(NSApplicationDidResignActiveNotification, nil, YES);
    watch(NSWindowDidChangeOcclusionStateNotification, self.window, NO);
    [self resize];
    [self updateGrab];
    [self updateAwake];
}
- (void)forget {
    for (id token in _watching) [NSNotificationCenter.defaultCenter removeObserver:token];
    [_watching removeAllObjects];
}
- (void)viewDidHide {
    [super viewDidHide];
    atomic_store(&_hidden, true);
    [self letGo];
    [self updateGrab];
    [self updateAwake];
}
- (void)viewDidUnhide {
    [super viewDidUnhide];
    atomic_store(&_hidden, false);
    [self redraw];
    [self updateGrab];
    [self updateAwake];
}
- (void)close {
    [self letGo];
    atomic_store(&_closed, true);
    [_clip turn:NO existing:NO];
    _clip = nil;
    if (_activity) [NSProcessInfo.processInfo endActivity:_activity];
    _activity = nil;
    if (self.window.firstResponder == self) [self.window makeFirstResponder:nil];
    [self removeFromSuperview];
    [self forget];
    [self updateGrab];
    [self updateAwake];
    os_unfair_lock_lock(&_lock);
    _newest = nil;
    _shown = nil;
    [_kept removeAllObjects];
    os_unfair_lock_unlock(&_lock);
    run_on(_decoding, ^{ [self dropDecoder]; });
    // A view must end on the main thread, and the queues still hold this one.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * Second)), dispatch_get_main_queue(), ^{ (void)self; });
}

#pragma mark Decoding (its own queue)

- (void)picture:(uint32_t)picture data:(NSData *)data flags:(uint8_t)flags {
    run_on(_decoding, ^{
        if (atomic_load(&self->_closed)) return;
        if (![self decode:picture data:data flags:flags]) otto_view_shown(self->_number, picture, 0, 0);
    });
}
- (void)dropDecoder {
    if (_decoder) {
        VTDecompressionSessionInvalidate(_decoder);
        CFRelease(_decoder);
    }
    _decoder = NULL;
    if (_format) CFRelease(_format);
    _format = NULL;
}
- (void)broken {
    if (atomic_load(&_closed)) return;
    uint64_t now = now_ns();
    if (_needsKey && now - _askedAt < 500 * Millisecond) return;
    _needsKey = YES;
    _askedAt = now;
    otto_view_broken(_number);
}
// NO when this picture will never be seen.
- (BOOL)decode:(uint32_t)picture data:(NSData *)data flags:(uint8_t)flags {
    const uint8_t *bytes = data.bytes;
    size_t length = data.length, at = 0;
    if (flags & OTTO_PIC_KEY) {
        const uint8_t *sets[32];
        size_t sizes[32], count = 0;
        NSString *target = nil;
        uint32_t step = 0;
        BOOL aimed = NO;
        if (length < 1) { [self broken]; return NO; }
        uint8_t total = bytes[at++];
        for (uint8_t i = 0; i < total; i++) {
            if (at + 2 > length) { [self broken]; return NO; }
            size_t size = (size_t)bytes[at] << 8 | bytes[at + 1];
            at += 2;
            if (at + size > length || count == 32) { [self broken]; return NO; }
            // What this and the next pictures show: see make_tag in screen_host.m.
            if (size && bytes[at] == 0xFF) {
                if (size < 6) { [self broken]; return NO; }
                const uint8_t *tag = bytes + at;
                aimed = tag[1] != 0;
                step = (uint32_t)tag[2] << 24 | (uint32_t)tag[3] << 16 | (uint32_t)tag[4] << 8 | tag[5];
                target = [[NSString alloc] initWithBytes:tag + 6 length:size - 6 encoding:NSUTF8StringEncoding];
            } else {
                sets[count] = bytes + at;
                sizes[count++] = size;
            }
            at += size;
        }
        BOOL hevc = flags & OTTO_PIC_HEVC;
        CMVideoFormatDescriptionRef format = NULL;
        // VPS, SPS and PPS; H.264 has no VPS.
        if (count >= (hevc ? 3 : 2)) {
            if (hevc) CMVideoFormatDescriptionCreateFromHEVCParameterSets(NULL, count, sets, sizes, 4, NULL, &format);
            else CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL, count, sets, sizes, 4, &format);
        }
        if (!format) { [self broken]; return NO; }
        if (![self prepare:format]) { [self broken]; return NO; }
        _target = target ?: @"";
        _targetStep = step;
        _targetAimed = aimed;
        _needsKey = NO;
    }
    if (_needsKey || !_decoder || at >= length) { [self broken]; return NO; }

    CMBlockBufferRef block = NULL;
    CMSampleBufferRef sample = NULL;
    size_t size = length - at;
    OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, size, NULL, NULL, 0, size, kCMBlockBufferAssureMemoryNowFlag, &block);
    if (status == noErr) status = CMBlockBufferReplaceDataBytes(bytes + at, block, 0, size);
    if (status == noErr) status = CMSampleBufferCreateReady(NULL, block, _format, 1, 0, NULL, 1, &size, &sample);
    if (status == noErr) {
        NSString *target = _target;
        uint32_t step = _targetStep;
        BOOL aimed = _targetAimed;
        uint64_t number = _number;
        dispatch_queue_t decoding = _decoding;
        __weak OttoScreenView *weak = self;
        status = VTDecompressionSessionDecodeFrameWithOutputHandler(_decoder, sample,
            kVTDecodeFrame_EnableAsynchronousDecompression | kVTDecodeFrame_1xRealTimePlayback, NULL,
            ^(OSStatus result, __unused VTDecodeInfoFlags info, CVImageBufferRef image, __unused CMTime time, __unused CMTime duration) {
                @autoreleasepool { guarded(^{
                    if (result == noErr && image) {
                        OttoPicture *made = [[OttoPicture alloc] initWithPixels:image number:picture target:target];
                        made.step = step;
                        made.aimed = aimed;
                        [weak decoded:made];
                        return;
                    }
                    otto_view_shown(number, picture, 0, 0);
                    run_on(decoding, ^{ [weak failed:result]; });
                }); }
            });
    }
    if (sample) CFRelease(sample);
    if (block) CFRelease(block);
    if (status == noErr) return YES;
    [self failed:status];
    return NO;
}
- (void)failed:(OSStatus)status {
    // The video service lost the session, for example while this Mac slept.
    if (status == kVTInvalidSessionErr || status == kVTVideoDecoderMalfunctionErr) [self dropDecoder];
    [self broken];
}
// Takes the format over. NO when this Mac cannot decode it.
- (BOOL)prepare:(CMVideoFormatDescriptionRef)format {
    CMVideoDimensions new = CMVideoFormatDescriptionGetDimensions(format), old = {0, 0};
    if (new.width < 1 || new.height < 1 || new.width > LargestSide || new.height > LargestSide) { CFRelease(format); return NO; }
    if (_format) old = CMVideoFormatDescriptionGetDimensions(_format);
    BOOL same = _decoder && new.width == old.width && new.height == old.height && VTDecompressionSessionCanAcceptFormatDescription(_decoder, format);
    if (!same) {
        // Its last pictures still come out: they were sent before this one.
        if (_decoder) VTDecompressionSessionWaitForAsynchronousFrames(_decoder);
        [self dropDecoder];
        NSDictionary *form = @{
            (__bridge id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
            (__bridge id)kCVPixelBufferMetalCompatibilityKey: @YES,
            (__bridge id)kCVPixelBufferIOSurfacePropertiesKey: @{},
        };
        if (VTDecompressionSessionCreate(NULL, format, NULL, (__bridge CFDictionaryRef)form, NULL, &_decoder) != noErr) _decoder = NULL;
        if (!_decoder) { CFRelease(format); return NO; }
        VTSessionSetProperty(_decoder, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
    }
    if (_format) CFRelease(_format);
    _format = format;
    return YES;
}

// From the decoder's own thread, in order.
- (void)decoded:(OttoPicture *)picture {
    if (atomic_load(&_closed)) return;
    NSString *target = picture.target;
    OttoPicture *missed = nil;
    BOOL show = YES;
    os_unfair_lock_lock(&_lock);
    if (target.length) {
        // One each, for an instant switch back.
        for (NSUInteger i = 0; i < _kept.count; i++) if ([_kept[i].target isEqual:target]) { [_kept removeObjectAtIndex:i]; break; }
        [_kept addObject:picture];
        double pixels = 0;
        for (OttoPicture *one in _kept) pixels += one.size.width * one.size.height;
        while (_kept.count > KeptPictures || (_kept.count > 1 && pixels > KeptPixels)) {
            pixels -= _kept[0].size.width * _kept[0].size.height;
            [_kept removeObjectAtIndex:0];
        }
    }
    _arriving = target;
    _step = picture.step;
    _aimed = picture.aimed;
    if (_wanted) {
        // Pictures of the screen that was left are still on their way.
        BOOL left = ![target isEqual:_wanted] && [_leaving containsObject:target];
        if (now_ns() >= _switchEnds || (!left && self.answered)) [self endSwitch];
        else if (left) show = NO;
    }
    if (show) {
        missed = _newest;
        _newest = picture;
    }
    os_unfair_lock_unlock(&_lock);
    if (!show) missed = picture;
    if (missed && !missed.again) otto_view_shown(_number, missed.number, missed.decoded, 0);
    if (show) run_on(_drawing, ^{ [self draw:NO]; });
}
// Under the lock: the other Mac has done what was asked last, and input goes to
// what arrives. Going away from a screen and back at once, its pictures never
// stop arriving, but input goes elsewhere for a moment.
- (BOOL)answered { return _aimed && (int32_t)(_step - _stepBefore) > 0; }
- (void)endSwitch {
    _wanted = nil;
    [_leaving removeAllObjects];
}
// Under the lock: puts the last picture of a target up. Gives the one that will
// not be seen because of it.
- (OttoPicture *)putUp:(NSString *)target {
    for (OttoPicture *picture in _kept) {
        if (![picture.target isEqual:target]) continue;
        OttoPicture *missed = _newest.again || _newest == picture ? nil : _newest;
        if (_newest != picture) picture.again = YES;
        _newest = picture;
        return missed;
    }
    return nil;
}
- (void)showTarget:(NSString *)target {
    if (!target.length) return;
    [self switchLate];
    OttoPicture *missed = nil;
    BOOL leaves = NO;
    os_unfair_lock_lock(&_lock);
    if (!(_wanted ? [_wanted isEqual:target] : [_arriving isEqual:target])) {
        leaves = YES;
        if (!_wanted) _stepBefore = _step;
        if (_arriving) [_leaving addObject:_arriving];
        if (_wanted) [_leaving addObject:_wanted];
        [_leaving removeObject:target];
        _wanted = [target copy];
        _switchEnds = now_ns() + SwitchTime;
        missed = [self putUp:target];
        // The other Mac shows this instead of what was asked for.
        if ([_arriving isEqual:target] && self.answered) [self endSwitch];
    }
    os_unfair_lock_unlock(&_lock);
    if (missed) otto_view_shown(_number, missed.number, missed.decoded, 0);
    if (!leaves) return;
    [self letGo];
    run_on(_drawing, ^{ [self draw:NO]; });
    __weak OttoScreenView *weak = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(SwitchTime + Millisecond)), dispatch_get_main_queue(), ^{
        guarded(^{ [weak switchLate]; });
    });
}
// No answer in time. What arrives goes up again before input goes there.
- (void)switchLate {
    OttoPicture *missed = nil;
    BOOL late = NO;
    os_unfair_lock_lock(&_lock);
    if (_wanted && now_ns() >= _switchEnds) {
        late = YES;
        [self endSwitch];
        if (_arriving && ![(_newest ?: _shown).target isEqual:_arriving]) missed = [self putUp:_arriving];
    }
    os_unfair_lock_unlock(&_lock);
    if (missed) otto_view_shown(_number, missed.number, missed.decoded, 0);
    if (late) run_on(_drawing, ^{ [self draw:NO]; });
}
// The picture on the glass is not yet what the other Mac takes input for.
- (BOOL)switching {
    os_unfair_lock_lock(&_lock);
    BOOL still = _wanted != nil;
    os_unfair_lock_unlock(&_lock);
    return still;
}

#pragma mark Drawing (its own queue)

- (void)redraw {
    if (_drawing) run_on(_drawing, ^{ [self draw:YES]; }); // AppKit may size a view that is not made yet
}

// Where a picture goes in an area, both in the same unit. At actual size a
// larger picture moves against the pointer, so that the point under the pointer
// is always as far along the picture as the pointer is along the view.
static CGRect box(CGSize picture, CGSize area, double pixel, BOOL actual, CGPoint pan) {
    double scale = actual ? pixel : MIN(area.width / picture.width, area.height / picture.height);
    double width = picture.width * scale, height = picture.height * scale;
    return CGRectMake((area.width - width) * (width > area.width ? pan.x : 0.5), (area.height - height) * (height > area.height ? pan.y : 0.5), width, height);
}

- (void)draw:(BOOL)again {
    os_unfair_lock_lock(&_lock);
    OttoPicture *fresh = _newest;
    _newest = nil;
    if (fresh) _shown = fresh;
    OttoPicture *picture = fresh ?: again ? _shown : nil;
    BOOL actual = _actual;
    CGPoint pan = _pan;
    os_unfair_lock_unlock(&_lock);
    if (!picture) return;
    BOOL report = fresh && !fresh.again;
    uint64_t number = _number;
    if (atomic_load(&_closed) || atomic_load(&_hidden) || ![self paint:picture actual:actual pan:pan report:report]) {
        if (report) otto_view_shown(number, fresh.number, fresh.decoded, 0);
    }
}
- (BOOL)paint:(OttoPicture *)picture actual:(BOOL)actual pan:(CGPoint)pan report:(BOOL)report {
    id<MTLRenderPipelineState> state = pipeline();
    if (!state || !_textures) return NO;
    CVPixelBufferRef pixels = picture.pixels;
    CVMetalTextureRef light = NULL, colour = NULL;
    CVMetalTextureCacheCreateTextureFromImage(NULL, _textures, pixels, NULL, MTLPixelFormatR8Unorm,
        CVPixelBufferGetWidthOfPlane(pixels, 0), CVPixelBufferGetHeightOfPlane(pixels, 0), 0, &light);
    CVMetalTextureCacheCreateTextureFromImage(NULL, _textures, pixels, NULL, MTLPixelFormatRG8Unorm,
        CVPixelBufferGetWidthOfPlane(pixels, 1), CVPixelBufferGetHeightOfPlane(pixels, 1), 1, &colour);
    id<CAMetalDrawable> drawable = light && colour ? [_metal nextDrawable] : nil;
    id<MTLCommandBuffer> buffer = drawable ? [commands() commandBuffer] : nil;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = drawable.texture;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 1);
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLRenderCommandEncoder> encoder = buffer ? [buffer renderCommandEncoderWithDescriptor:pass] : nil;
    if (!encoder) {
        if (light) CFRelease(light);
        if (colour) CFRelease(colour);
        return NO;
    }
    CGSize area = CGSizeMake(drawable.texture.width, drawable.texture.height);
    CGRect r = box(picture.size, area, 1, actual, pan);
    if (actual) r.origin = CGPointMake(round(r.origin.x), round(r.origin.y));
    float place[4] = {
        (float)(r.size.width / area.width), (float)(r.size.height / area.height),
        (float)(CGRectGetMidX(r) / area.width * 2 - 1), (float)(1 - CGRectGetMidY(r) / area.height * 2),
    };
    [encoder setRenderPipelineState:state];
    [encoder setVertexBytes:place length:sizeof place atIndex:0];
    [encoder setFragmentTexture:CVMetalTextureGetTexture(light) atIndex:0];
    [encoder setFragmentTexture:CVMetalTextureGetTexture(colour) atIndex:1];
    [encoder drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
    [encoder endEncoding];
    if (report) {
        uint64_t number = _number, decoded = picture.decoded;
        uint32_t which = picture.number;
        [drawable addPresentedHandler:^(id<MTLDrawable> shown) {
            otto_view_shown(number, which, decoded, (uint64_t)(MAX(0, shown.presentedTime) * 1e9));
        }];
    }
    [buffer addCompletedHandler:^(__unused id<MTLCommandBuffer> done) {
        // The GPU reads the picture until here.
        (void)picture;
        CFRelease(light);
        CFRelease(colour);
    }];
    [buffer presentDrawable:drawable];
    [buffer commit];
    return YES;
}

#pragma mark What Rust sets

- (void)viewOnly:(BOOL)viewOnly allShortcuts:(BOOL)allShortcuts actual:(BOOL)actual {
    if (viewOnly && !_viewOnly) [self letGo];
    _viewOnly = viewOnly;
    _allShortcuts = allShortcuts;
    _grabTold = NO;
    os_unfair_lock_lock(&_lock);
    BOOL changed = _actual != actual;
    _actual = actual;
    os_unfair_lock_unlock(&_lock);
    if (changed) [self redraw];
    [self updateGrab];
    [self renewShape];
}
// Someone may only be watching, so this Mac neither dims nor sleeps while the
// picture can be seen. A lost connection gets a minute to come back.
- (void)updateAwake {
    BOOL wanted = !atomic_load(&_closed) && self.window && !self.hiddenOrHasHiddenAncestor &&
        (self.window.occlusionState & NSWindowOcclusionStateVisible) && now_ns() < _awakeUntil;
    if (wanted == (_awake != 0)) return;
    if (wanted) {
        if (IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleDisplaySleep, kIOPMAssertionLevelOn,
                CFSTR("Otto shows another Mac"), &_awake) != kIOReturnSuccess) _awake = 0;
    } else {
        IOPMAssertionRelease(_awake);
        _awake = 0;
    }
}
- (void)status:(NSString *)text {
    if (!text.length) _awakeUntil = UINT64_MAX;
    else if (_awakeUntil == UINT64_MAX) {
        _awakeUntil = now_ns() + 60 * Second;
        __weak OttoScreenView *weak = self;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(60 * Second + Millisecond)), dispatch_get_main_queue(), ^{
            guarded(^{ [weak updateAwake]; });
        });
    }
    [self updateAwake];
    if (!text.length) {
        [_shade removeFromSuperview];
        _shade = nil;
    } else {
        [self letGo];
        BOOL first = !_shade;
        if (first) {
            _shade = [[OttoShade alloc] initWithFrame:self.bounds];
            _shade.wantsLayer = YES;
            [self addSubview:_shade];
        }
        if (![_shade.text isEqual:text]) {
            _shade.text = text;
            [_shade setNeedsDisplay:YES];
            NSAccessibilityPostNotificationWithUserInfo(NSApp, NSAccessibilityAnnouncementRequestedNotification,
                @{NSAccessibilityAnnouncementKey: text, NSAccessibilityPriorityKey: @(NSAccessibilityPriorityMedium)});
        }
        if (first && !NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) {
            _shade.alphaValue = 0;
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *context) {
                context.duration = 0.15;
                self->_shade.animator.alphaValue = 1;
            }];
        }
    }
    [self updateGrab];
    [self renewShape];
}
- (void)pointer:(NSDictionary *)shape {
    NSString *text = shape[@"png"];
    NSNumber *x = shape[@"hot_x"], *y = shape[@"hot_y"], *width = shape[@"width"], *height = shape[@"height"];
    for (id number in @[(id)x ?: @"", (id)y ?: @"", (id)width ?: @"", (id)height ?: @""]) if (![number isKindOfClass:NSNumber.class]) return;
    if (![text isKindOfClass:NSString.class]) return;
    double w = width.doubleValue, h = height.doubleValue;
    if (!(w >= 1 && w <= 256 && h >= 1 && h <= 256)) return;
    NSData *png = [[NSData alloc] initWithBase64EncodedString:text options:0];
    NSBitmapImageRep *rep = png ? [NSBitmapImageRep imageRepWithData:png] : nil;
    if (!rep || rep.pixelsWide > 1024 || rep.pixelsHigh > 1024) return;
    NSImage *image = [[NSImage alloc] initWithSize:NSMakeSize(w, h)];
    rep.size = image.size;
    [image addRepresentation:rep];
    _cursor = [[NSCursor alloc] initWithImage:image hotSpot:NSMakePoint(MIN(MAX(x.doubleValue, 0), w), MIN(MAX(y.doubleValue, 0), h))];
    [self renewShape];
}
// The page below still gets the mouse moves and sets its own pointer. WebKit
// leaves it alone over an active cursor rect; in case it does not, each move
// sets it again.
- (NSCursor *)shape { return (self.blocked ? nil : _cursor) ?: NSCursor.arrowCursor; }
- (void)resetCursorRects { [self addCursorRect:self.visibleRect cursor:self.shape]; }
- (void)cursorUpdate:(__unused NSEvent *)event { [self setShape]; }
- (void)setShape {
    NSCursor *shape = self.shape;
    if (NSCursor.currentCursor != shape) [shape set];
}
// The shape changed: at once, also while a button is held.
- (void)renewShape {
    [self.window invalidateCursorRectsForView:self];
    if (!NSApp.active || !self.window.keyWindow || self.hiddenOrHasHiddenAncestor) return;
    if (NSPointInRect([self convertPoint:self.window.mouseLocationOutsideOfEventStream fromView:nil], self.visibleRect)) [self setShape];
}
- (void)clipboard:(BOOL)on text:(NSString *)text {
    if (!_clip) {
        uint64_t number = _number;
        __weak OttoScreenView *weak = self;
        _clip = [[OttoClip alloc] initWithSend:^(NSString *copied) { otto_view_copied(number, copied.UTF8String); }
            inFront:^BOOL {
                OttoScreenView *view = weak;
                // Not under a status line: without a connection it would be lost.
                return view && !view->_shade && NSApp.active && view.window.keyWindow && !view.hiddenOrHasHiddenAncestor;
            }];
    }
    if (on && text) [_clip put:text];
    [_clip turn:on existing:!text];
}

// The whole view as it is on the screen, for the page to show in its place.
- (NSString *)snapshot {
    os_unfair_lock_lock(&_lock);
    OttoPicture *picture = _shown;
    BOOL actual = _actual;
    CGPoint pan = _pan;
    os_unfair_lock_unlock(&_lock);
    double scale = self.window.backingScaleFactor ?: 2, width = MAX(1, self.bounds.size.width), height = MAX(1, self.bounds.size.height);
    double sharp = MIN(scale, 2560 / MAX(width, height));
    size_t w = (size_t)MAX(1, round(width * sharp)), h = (size_t)MAX(1, round(height * sharp));
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(NULL, w, h, 8, 0, space, (CGBitmapInfo)kCGImageAlphaNoneSkipLast);
    NSString *text = nil;
    if (context) {
        CGContextSetRGBFillColor(context, 0, 0, 0, 1);
        CGContextFillRect(context, CGRectMake(0, 0, w, h));
        CGImageRef image = NULL;
        if (picture && VTCreateCGImageFromCVPixelBuffer(picture.pixels, NULL, &image) == noErr && image) {
            // The numbers are sRGB, as on the glass, whatever the stream says.
            CGImageRef exact = CGImageCreateCopyWithColorSpace(image, space);
            CGRect r = box(picture.size, CGSizeMake(width, height), 1 / scale, actual, pan);
            CGRect up = CGRectMake(r.origin.x * sharp, (height - CGRectGetMaxY(r)) * sharp, r.size.width * sharp, r.size.height * sharp);
            CGContextSetInterpolationQuality(context, kCGInterpolationMedium);
            CGContextDrawImage(context, up, exact ?: image);
            if (exact) CGImageRelease(exact);
            CGImageRelease(image);
        }
        if (_shade) {
            CGContextSaveGState(context);
            CGContextTranslateCTM(context, 0, h);
            CGContextScaleCTM(context, sharp, -sharp);
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithCGContext:context flipped:YES];
            [_shade drawLineIn:NSMakeRect(0, 0, width, height)];
            [NSGraphicsContext restoreGraphicsState];
            CGContextRestoreGState(context);
        }
        CGImageRef whole = CGBitmapContextCreateImage(context);
        if (whole) {
            NSData *jpeg = [[[NSBitmapImageRep alloc] initWithCGImage:whole] representationUsingType:NSBitmapImageFileTypeJPEG
                properties:@{NSImageCompressionFactor: @0.85}];
            CGImageRelease(whole);
            text = [@"data:image/jpeg;base64," stringByAppendingString:[jpeg base64EncodedStringWithOptions:0] ?: @""];
        }
        CGContextRelease(context);
    }
    CGColorSpaceRelease(space);
    return text ?: @"";
}

#pragma mark Mouse

// Nothing goes to the other Mac: only looking, or no connection.
- (BOOL)blocked { return _viewOnly || _shade || atomic_load(&_closed); }

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *old in self.trackingAreas) [self removeTrackingArea:old];
    [self addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseMoved | NSTrackingCursorUpdate | NSTrackingActiveInKeyWindow | NSTrackingInVisibleRect owner:self userInfo:nil]];
}
static uint64_t flags_of(NSEvent *event) {
    CGEventRef raw = event.CGEvent;
    return raw ? CGEventGetFlags(raw) : event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
}
// Finds the point in the picture. NO beside it, unless a held button goes on.
- (BOOL)find:(NSEvent *)event held:(BOOL)held {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    CGSize area = self.bounds.size;
    if (area.width < 1 || area.height < 1) return NO;
    CGPoint pan = CGPointMake(MIN(MAX(p.x / area.width, 0), 1), MIN(MAX(p.y / area.height, 0), 1));
    os_unfair_lock_lock(&_lock);
    CGSize size = _shown ? _shown.size : CGSizeZero;
    BOOL actual = _actual, moved = !CGPointEqualToPoint(pan, _pan);
    _pan = pan;
    os_unfair_lock_unlock(&_lock);
    if (size.width < 1 || size.height < 1) return NO;
    CGRect r = box(size, area, 1 / (self.window.backingScaleFactor ?: 2), actual, pan);
    if (actual && moved && (r.size.width > area.width || r.size.height > area.height)) [self redraw];
    double x = (p.x - r.origin.x) / r.size.width, y = (p.y - r.origin.y) / r.size.height;
    if (!held && (x < 0 || x > 1 || y < 0 || y > 1)) return NO;
    _x = (float)MIN(MAX(x, 0), 1);
    _y = (float)MIN(MAX(y, 0), 1);
    return YES;
}
- (void)send:(uint32_t)kind a:(int32_t)a b:(int32_t)b c:(int32_t)c d:(int32_t)d flags:(uint64_t)flags {
    otto_view_input(_number, kind, _x, _y, a, b, c, d, flags);
}
- (void)move:(NSEvent *)event held:(BOOL)held {
    [self setShape];
    if (![self find:event held:held] || self.blocked || self.switching) return;
    [self send:OTTO_IN_MOVE a:0 b:0 c:0 d:0 flags:flags_of(event)];
}
- (void)press:(NSEvent *)event button:(NSInteger)button {
    if (self.window.firstResponder != self) [self.window makeFirstResponder:self];
    if (button < 0 || button > 31 || ![self find:event held:NO] || self.blocked || self.switching) return;
    _buttons[button] = true;
    [self send:OTTO_IN_DOWN a:(int32_t)button b:(int32_t)event.clickCount c:0 d:0 flags:flags_of(event)];
}
- (void)lift:(NSEvent *)event button:(NSInteger)button {
    if (button < 0 || button > 31 || !_buttons[button]) return;
    [self find:event held:YES];
    _buttons[button] = false;
    [self send:OTTO_IN_UP a:(int32_t)button b:(int32_t)event.clickCount c:0 d:0 flags:flags_of(event)];
}
- (void)mouseMoved:(NSEvent *)event { [self move:event held:NO]; }
- (void)mouseDragged:(NSEvent *)event { [self move:event held:_buttons[0]]; }
- (void)rightMouseDragged:(NSEvent *)event { [self move:event held:_buttons[1]]; }
- (void)otherMouseDragged:(NSEvent *)event { [self move:event held:YES]; }
- (void)mouseDown:(NSEvent *)event { [self press:event button:0]; }
- (void)mouseUp:(NSEvent *)event { [self lift:event button:0]; }
- (void)rightMouseDown:(NSEvent *)event { [self press:event button:1]; }
- (void)rightMouseUp:(NSEvent *)event { [self lift:event button:1]; }
- (void)otherMouseDown:(NSEvent *)event { [self press:event button:event.buttonNumber]; }
- (void)otherMouseUp:(NSEvent *)event { [self lift:event button:event.buttonNumber]; }
static int32_t field(CGEventRef event, CGEventField which) {
    return (int32_t)MIN(MAX(CGEventGetIntegerValueField(event, which), INT32_MIN), INT32_MAX);
}
- (void)scrollWheel:(NSEvent *)event {
    CGEventRef raw = event.CGEvent;
    if (!raw || ![self find:event held:NO] || self.blocked || self.switching) return;
    [self send:OTTO_IN_SCROLL a:field(raw, kCGScrollWheelEventPointDeltaAxis1) b:field(raw, kCGScrollWheelEventPointDeltaAxis2)
        c:field(raw, kCGScrollWheelEventScrollPhase) d:field(raw, kCGScrollWheelEventMomentumPhase) flags:CGEventGetFlags(raw)];
}

#pragma mark Keyboard

// Before the menus and the page see a key: Command-Q, W and N go to the other
// Mac too, and AppKit gives no view a key-up while Command is held.
static void listen_to_keys(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown | NSEventMaskKeyUp | NSEventMaskFlagsChanged handler:^NSEvent *(NSEvent *event) {
            OttoScreenView *view = focused();
            CGEventRef raw = view ? event.CGEvent : NULL;
            __block BOOL taken = NO;
            if (raw) guarded(^{ taken = [view key:raw]; });
            return taken ? nil : event;
        }];
    });
}
// YES when the key is not for this Mac.
- (BOOL)key:(CGEventRef)event {
    CGEventType type = CGEventGetType(event);
    int64_t code = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    uint64_t flags = CGEventGetFlags(event);
    if (code < 0 || code > 255) return NO;
    if (type == kCGEventKeyDown) {
        BOOL again = CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat) != 0;
        NSString *chord = chord_of(event);
        if (chord) {
            // The other Mac has Control and Option down by now.
            [self letGo];
            if (!again) otto_view_chord(_number, chord.UTF8String);
            return YES;
        }
        if (self.blocked) return NO;
        _keys[code] = true;
        [self send:OTTO_IN_KEY a:(int32_t)code b:1 c:again ? 1 : 0 d:locks(event) ? 1 : 0 flags:flags];
        return YES;
    }
    if (type == kCGEventKeyUp) {
        if (!_keys[code]) return !self.blocked;
        _keys[code] = false;
        [self send:OTTO_IN_KEY a:(int32_t)code b:0 c:0 d:0 flags:flags];
        return YES;
    }
    if (type != kCGEventFlagsChanged) return NO;
    for (size_t i = 0; i < sizeof Modifiers / sizeof *Modifiers; i++) {
        if (Modifiers[i].code != code) continue;
        // Some keyboards do not say which side.
        BOOL down = Modifiers[i].side && (flags & Sides) ? (flags & Modifiers[i].side) != 0 : (flags & Modifiers[i].any) != 0;
        if (down && self.blocked) return NO;
        if (_modifiers[code] == down) return !self.blocked;
        _modifiers[code] = down;
        [self send:OTTO_IN_FLAGS a:(int32_t)code b:down ? 1 : 0 c:0 d:0 flags:flags];
        return YES;
    }
    return !self.blocked;
}
// Only a key the monitor left alone comes here. No beep for it.
- (void)keyDown:(__unused NSEvent *)event {}
- (void)keyUp:(__unused NSEvent *)event {}

// Else a key held while the focus leaves would stay down on the other Mac.
- (void)letGo {
    if (atomic_load(&_closed)) return;
    for (int32_t i = 0; i < 32; i++) if (_buttons[i]) {
        _buttons[i] = false;
        [self send:OTTO_IN_UP a:i b:1 c:0 d:0 flags:0];
    }
    for (int32_t i = 0; i < 256; i++) if (_keys[i]) {
        _keys[i] = false;
        [self send:OTTO_IN_KEY a:i b:0 c:0 d:0 flags:0];
    }
    for (int32_t i = 0; i < 256; i++) if (_modifiers[i]) {
        _modifiers[i] = false;
        if (i != 57) [self send:OTTO_IN_FLAGS a:i b:0 c:0 d:0 flags:0];
    }
}
- (BOOL)becomeFirstResponder {
    // The window names its first responder only after this returns.
    run_on(dispatch_get_main_queue(), ^{ [self updateGrab]; });
    return YES;
}
- (BOOL)resignFirstResponder {
    [self letGo];
    run_on(dispatch_get_main_queue(), ^{ [self updateGrab]; });
    return YES;
}
- (void)updateGrab {
    OttoScreenView *view = focused();
    set_grab(view && view->_allShortcuts && !view.blocked);
    if (!_allShortcuts || atomic_load(&_closed)) return;
    BOOL works = can_grab();
    if (_grabTold && works == _grabWorks) return;
    _grabTold = YES;
    _grabWorks = works;
    otto_view_grab(_number, works);
}
@end

#pragma mark - Called from Rust

// The page in a window has the same origin as the coordinates Rust gives.
static NSView *page_parent(id target) {
    Class web = NSClassFromString(@"WKWebView");
    if (![target isKindOfClass:NSWindow.class]) {
        if (![target isKindOfClass:NSView.class]) return nil;
        return web && [target isKindOfClass:web] ? ((NSView *)target).superview : target;
    }
    NSView *content = ((NSWindow *)target).contentView;
    if (!content || !web) return content;
    NSMutableArray<NSView *> *left = [NSMutableArray arrayWithObject:content];
    while (left.count) {
        NSView *next = left.firstObject;
        [left removeObjectAtIndex:0];
        if ([next isKindOfClass:web]) return next.superview ?: content;
        [left addObjectsFromArray:next.subviews];
    }
    return content;
}

bool otto_view_open(uint64_t view, void *window, double x, double y, double width, double height) {
    __block BOOL opened = NO;
    if (@available(macOS 14.0, *)) guarded(^{
        NSView *parent = window ? page_parent((__bridge id)window) : nil;
        if (!parent || !gpu()) return;
        otto_view_close(view);
        OttoScreenView *made = [[OttoScreenView alloc] initWithNumber:view];
        if (!made) return;
        os_unfair_lock_lock(&gate);
        if (!views) views = [NSMutableDictionary new];
        views[@(view)] = made;
        os_unfair_lock_unlock(&gate);
        listen_to_keys();
        [parent addSubview:made];
        [made place:NSMakeRect(x, y, MAX(0, width), MAX(0, height))];
        opened = YES;
    });
    return opened;
}
void otto_view_bounds(uint64_t view, double x, double y, double width, double height) {
    guarded(^{ [view_of(view) place:NSMakeRect(x, y, MAX(0, width), MAX(0, height))]; });
}
void otto_view_visible(uint64_t view, bool visible) {
    guarded(^{ view_of(view).hidden = !visible; });
}
void otto_view_focus(uint64_t view) {
    guarded(^{
        OttoScreenView *it = view_of(view);
        [it.window makeFirstResponder:it];
    });
}
void otto_view_options(uint64_t view, bool view_only, bool all_shortcuts, bool actual) {
    guarded(^{ [view_of(view) viewOnly:view_only allShortcuts:all_shortcuts actual:actual]; });
}
void otto_view_target(uint64_t view, const char *target) {
    guarded(^{ [view_of(view) showTarget:target ? @(target) : nil]; });
}
void otto_view_status(uint64_t view, const char *text) {
    guarded(^{ [view_of(view) status:text ? @(text) : nil]; });
}
void otto_view_cursor(uint64_t view, const char *json) {
    guarded(^{
        if (!json) return;
        id shape = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)] options:0 error:nil];
        if ([shape isKindOfClass:NSDictionary.class]) [view_of(view) pointer:shape];
    });
}
char *otto_view_snapshot(uint64_t view) {
    __block NSString *text = nil;
    guarded(^{ text = [view_of(view) snapshot]; });
    return strdup(text.UTF8String ?: "");
}
void otto_view_close(uint64_t view) {
    guarded(^{
        os_unfair_lock_lock(&gate);
        OttoScreenView *it = views[@(view)];
        [views removeObjectForKey:@(view)];
        os_unfair_lock_unlock(&gate);
        [it close];
    });
}
void otto_view_picture(uint64_t view, uint32_t picture, const uint8_t *data, size_t length, uint8_t flags) {
    if (!data || !length) return;
    @autoreleasepool {
        // The bytes are Rust's again when this returns.
        guarded(^{ [view_of(view) picture:picture data:[NSData dataWithBytes:data length:length] flags:flags]; });
    }
}
void otto_view_clipboard(uint64_t view, bool on, const char *text) {
    guarded(^{ [view_of(view) clipboard:on text:text ? @(text) : nil]; });
}
