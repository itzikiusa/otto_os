// The controlled Mac: shows one of its screens or apps to another Mac and lets
// that Mac use mouse and keyboard here. Rust owns the network and the rights.
//
// Three serial queues, none of them the main one:
//   control  what is shown, and the state that is sent
//   pictures capture and encoder
//   input    mouse and keyboard, and what is held down
// They pass values to each other and never wait for each other.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <dlfcn.h>
#import <mach/mach_time.h>
#import <os/lock.h>
#import <stdatomic.h>
#import <time.h>
#import <unistd.h>
#import "screen.h"

// Marks the events made here, so they are not taken for the person at this Mac.
static const int64_t Ours = 0x4F54544F52454D;
static const uint64_t Second = 1000000000ull;
static const uint64_t Millisecond = 1000000ull;
static const NSUInteger LongestCopy = 256 * 1024; // msg.rs MAX_CLIPBOARD
static NSString *const PowerName = @"Otto screen control";

static uint64_t now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }
static uint64_t mach_ns(uint64_t ticks) {
    static mach_timebase_info_data_t base;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ mach_timebase_info(&base); });
    return ticks * base.numer / base.denom;
}
static void guarded(dispatch_block_t work) {
    @try { work(); }
    @catch (NSException *e) { NSLog(@"screen control: %@", e.name); }
}
static dispatch_queue_t serial(const char *name) {
    return dispatch_queue_create(name, dispatch_queue_attr_make_with_qos_class(
        dispatch_queue_attr_make_with_autorelease_frequency(DISPATCH_QUEUE_SERIAL, DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM),
        QOS_CLASS_USER_INTERACTIVE, 0));
}
static void run_on(dispatch_queue_t queue, dispatch_block_t work) {
    dispatch_async(queue, ^{ guarded(work); });
}
static void later(dispatch_queue_t queue, uint64_t ns, dispatch_block_t work) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)ns), queue, ^{ guarded(work); });
}
// An app chooses its own name, and half a surrogate pair in it has no JSON.
static NSString *plain(NSString *text) {
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding allowLossyConversion:YES];
    return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] ?: @"" : @"";
}
static NSString *json(id value) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:NSJSONWritingSortedKeys error:nil];
    return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : nil;
}

#pragma mark - What macOS says about this Mac

static BOOL screen_locked(void) {
    NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
    return [session[@"CGSSessionScreenIsLocked"] boolValue];
}

// From macOS 27.3 the plain check also says yes when only some apps may be
// controlled. The names are looked up, as an older SDK does not have them.
static BOOL control_allowed(BOOL ask) {
    NSMutableDictionary *options = [@{(__bridge id)kAXTrustedCheckOptionPrompt: @(ask)} mutableCopy];
    CFStringRef *which = dlsym(RTLD_DEFAULT, "kAXTrustedCheckOptionTargetBundleIdentifier");
    CFStringRef *every = dlsym(RTLD_DEFAULT, "kAXTrustedCheckTargetAllApplications");
    if (which && every && *which && *every) options[(__bridge id)*which] = (__bridge id)*every;
    return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options);
}

static BOOL stays_awake(void) {
    // Otto's own "keep awake" counts, a running session does not: it ends.
    CFDictionaryRef held = NULL;
    if (IOPMCopyAssertionsByProcess(&held) == kIOReturnSuccess && held) {
        NSDictionary *all = CFBridgingRelease(held);
        for (NSDictionary *one in all[@(getpid())]) {
            NSString *type = one[(__bridge id)kIOPMAssertionTypeKey];
            if ([one[(__bridge id)kIOPMAssertionNameKey] isEqual:PowerName] || [one[(__bridge id)kIOPMAssertionLevelKey] intValue] == 0) continue;
            if ([type isEqual:(__bridge id)kIOPMAssertionTypePreventUserIdleSystemSleep] ||
                [type isEqual:(__bridge id)kIOPMAssertionTypePreventSystemSleep]) return YES;
        }
    }
    // What System Settings and pmset store. IOKit has no public call for it.
    CFDictionaryRef (*copy)(void) = dlsym(RTLD_DEFAULT, "IOPMCopyPMPreferences");
    if (!copy) return NO;
    NSDictionary *stored = CFBridgingRelease(copy());
    if (![stored isKindOfClass:NSDictionary.class]) return NO;
    NSDictionary *power = stored[@"AC Power"];
    if (![power isKindOfClass:NSDictionary.class]) return NO;
    NSNumber *minutes = power[@"System Sleep Timer"];
    return minutes && minutes.intValue == 0;
}

static void open_privacy(NSString *anchor) {
    NSURL *url = [NSURL URLWithString:[@"x-apple.systempreferences:com.apple.preference.security?" stringByAppendingString:anchor]];
    dispatch_async(dispatch_get_main_queue(), ^{ guarded(^{ [NSWorkspace.sharedWorkspace openURL:url]; }); });
}

// The process an XPC service works for, such as the app behind a file dialog.
static pid_t works_for(pid_t pid) {
    static pid_t (*find)(pid_t);
    static dispatch_once_t once;
    dispatch_once(&once, ^{ find = dlsym(RTLD_DEFAULT, "responsibility_get_pid_responsible_for_pid"); });
    return find ? find(pid) : -1;
}

static NSArray<NSDictionary *> *windows_now(BOOL all) {
    CGWindowListOption which = (all ? kCGWindowListOptionAll : kCGWindowListOptionOnScreenOnly) | kCGWindowListExcludeDesktopElements;
    return CFBridgingRelease(CGWindowListCopyWindowInfo(which, kCGNullWindowID)) ?: @[];
}
static CGRect window_frame(NSDictionary *window) {
    CGRect r = CGRectNull;
    CFDictionaryRef bounds = (__bridge CFDictionaryRef)window[(__bridge id)kCGWindowBounds];
    return bounds && CGRectMakeWithDictionaryRepresentation(bounds, &r) ? r : CGRectNull;
}
static pid_t window_owner(NSDictionary *window) { return [window[(__bridge id)kCGWindowOwnerPID] intValue]; }
static BOOL window_seen(NSDictionary *window) {
    NSNumber *alpha = window[(__bridge id)kCGWindowAlpha];
    return !alpha || alpha.doubleValue > 0;
}
// Grows when an app starts to drag something that can be dropped.
static NSInteger drag_count(void) { return [NSPasteboard pasteboardWithName:NSPasteboardNameDrag].changeCount; }
static double area(CGRect r) { return CGRectIsNull(r) ? 0 : r.size.width * r.size.height; }

// Works for a hidden app, a window in the Dock and another Space. Waits for
// the app for a moment, so never on the main thread.
static void bring_forward(pid_t pid, BOOL restore) {
    NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
    if (!app) return;
    if (app.hidden) [app unhide];
    AXUIElementRef element = AXUIElementCreateApplication(pid);
    if (element) {
        AXUIElementSetMessagingTimeout(element, 0.25);
        // macOS 14 may ignore activate from an app that is not in front itself.
        AXUIElementSetAttributeValue(element, kAXFrontmostAttribute, kCFBooleanTrue);
        CFTypeRef windows = NULL;
        if (restore && AXUIElementCopyAttributeValue(element, kAXWindowsAttribute, &windows) == kAXErrorSuccess && windows) {
            NSArray *list = CFBridgingRelease(windows);
            id first = [list isKindOfClass:NSArray.class] ? list.firstObject : nil;
            if (first) AXUIElementSetAttributeValue((__bridge AXUIElementRef)first, kAXMinimizedAttribute, kCFBooleanFalse);
        }
        CFRelease(element);
    }
    [app activateWithOptions:NSApplicationActivateAllWindows];
}

#pragma mark - Displays

@interface OttoDisplay : NSObject
@property CGDirectDisplayID number;
@property CGRect frame; // points, in the desktop's coordinates; may be negative
@property double scale;
@property(copy) NSString *name;
@property BOOL primary;
- (NSString *)target;
- (BOOL)same:(OttoDisplay *)other;
@end
@implementation OttoDisplay
- (NSString *)target { return [NSString stringWithFormat:@"screen:%u", self.number]; }
- (BOOL)same:(OttoDisplay *)other {
    return other && self.number == other.number && self.scale == other.scale && CGRectEqualToRect(self.frame, other.frame);
}
@end

static NSArray<OttoDisplay *> *displays_now(NSDictionary<NSNumber *, NSString *> *names) {
    CGDirectDisplayID ids[32];
    uint32_t count = 0;
    if (CGGetActiveDisplayList(32, ids, &count) != kCGErrorSuccess) return @[];
    NSMutableArray<OttoDisplay *> *all = [NSMutableArray new];
    for (uint32_t i = 0; i < count; i++) {
        // A mirror shows what its original shows.
        if (CGDisplayMirrorsDisplay(ids[i]) != kCGNullDirectDisplay) continue;
        OttoDisplay *d = [OttoDisplay new];
        d.number = ids[i];
        d.frame = CGDisplayBounds(ids[i]);
        if (CGRectIsEmpty(d.frame)) continue;
        d.primary = CGDisplayIsMain(ids[i]);
        d.scale = 1;
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(ids[i]);
        if (mode) {
            if (CGDisplayModeGetWidth(mode)) d.scale = (double)CGDisplayModeGetPixelWidth(mode) / (double)CGDisplayModeGetWidth(mode);
            CGDisplayModeRelease(mode);
        }
        [all addObject:d];
    }
    [all sortUsingComparator:^NSComparisonResult(OttoDisplay *a, OttoDisplay *b) {
        if (a.frame.origin.x != b.frame.origin.x) return a.frame.origin.x < b.frame.origin.x ? NSOrderedAscending : NSOrderedDescending;
        if (a.frame.origin.y != b.frame.origin.y) return a.frame.origin.y < b.frame.origin.y ? NSOrderedAscending : NSOrderedDescending;
        return NSOrderedSame;
    }];
    [all enumerateObjectsUsingBlock:^(OttoDisplay *d, NSUInteger i, __unused BOOL *stop) {
        d.name = names[@(d.number)] ?: [NSString stringWithFormat:@"Screen %lu", (unsigned long)i + 1];
    }];
    return all;
}

#pragma mark - Clipboard

// Text between the two pasteboards. Shared with screen_view.m. Main thread, as
// the clipboard history reads the same pasteboard object there.
@interface OttoClip : NSObject
// inFront: whether copies made on this Mac are for the other one now.
- (instancetype)initWithSend:(void (^)(NSString *text))send inFront:(BOOL (^)(void))inFront;
// existing: also send what was copied before this was turned on.
- (void)turn:(BOOL)on existing:(BOOL)existing;
- (void)put:(NSString *)text;
- (void)look;
// NO: this copy is never sent, also not later. None: every copy may be.
@property(copy) BOOL (^mayLeave)(void);
@end
@implementation OttoClip {
    void (^_send)(NSString *);
    BOOL (^_inFront)(void);
    dispatch_source_t _timer;
    NSInteger _seen;
    NSString *_last;
}
- (instancetype)initWithSend:(void (^)(NSString *))send inFront:(BOOL (^)(void))inFront {
    if ((self = [super init])) {
        _send = [send copy];
        _inFront = [inFront copy];
    }
    return self;
}
- (void)dealloc { if (_timer) dispatch_source_cancel(_timer); }
- (void)turn:(BOOL)on existing:(BOOL)existing {
    if (on == (_timer != nil)) return;
    if (!on) {
        dispatch_source_cancel(_timer);
        _timer = nil;
        return;
    }
    _seen = existing ? -1 : NSPasteboard.generalPasteboard.changeCount;
    // macOS does not tell when something was copied.
    _timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    dispatch_source_set_timer(_timer, DISPATCH_TIME_NOW, 300 * Millisecond, 50 * Millisecond);
    __weak OttoClip *weak = self;
    dispatch_source_set_event_handler(_timer, ^{ guarded(^{ [weak look]; }); });
    dispatch_resume(_timer);
}
- (void)look {
    NSPasteboard *board = NSPasteboard.generalPasteboard;
    if (board.changeCount == _seen || !_inFront()) return;
    _seen = board.changeCount;
    if (self.mayLeave && !self.mayLeave()) return;
    if (@available(macOS 15.4, *)) {
        // Each read would show an alert, or is refused.
        NSPasteboardAccessBehavior access = board.accessBehavior;
        if (access == NSPasteboardAccessBehaviorAsk || access == NSPasteboardAccessBehaviorAlwaysDeny) return;
    }
    // Password managers mark what must not be kept or passed on.
    static NSSet<NSString *> *secret;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        secret = [NSSet setWithArray:@[@"org.nspasteboard.ConcealedType", @"org.nspasteboard.TransientType",
            @"org.nspasteboard.AutoGeneratedType", @"com.apple.is-sensitive", @"com.agilebits.onepassword",
            @"de.petermaurer.TransientPasteboardType", @"net.antelle.keeweb"]];
    });
    for (NSPasteboardItem *item in board.pasteboardItems)
        for (NSString *type in item.types) if ([secret containsObject:type]) return;
    for (NSString *type in board.types) if ([secret containsObject:type]) return;
    NSString *text = [board stringForType:NSPasteboardTypeString];
    if (!text.length || [text isEqualToString:_last]) return;
    text = plain(text);
    if ([text lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > LongestCopy) return;
    _last = text;
    _send(text);
}
- (void)put:(NSString *)text {
    if (!text.length) return;
    NSPasteboard *board = NSPasteboard.generalPasteboard;
    _last = [text copy];
    [board clearContents];
    [board setString:text forType:NSPasteboardTypeString];
    _seen = board.changeCount; // ours: nothing to send back
}
@end

#pragma mark - Encoder

@interface OttoEncoder : NSObject
@property(readonly) size_t width, height;
@property(readonly, copy) NSString *name;
- (instancetype)initWithWidth:(size_t)width height:(size_t)height bitrate:(int32_t)bitrate;
- (void)setBitrate:(int32_t)bitrate;
- (void)finish; // waits for the pictures it still has
- (OSStatus)encode:(CVPixelBufferRef)picture at:(uint64_t)ns key:(BOOL)key done:(VTCompressionOutputHandler)done;
@end
@implementation OttoEncoder {
    VTCompressionSessionRef _session;
}
- (instancetype)initWithWidth:(size_t)width height:(size_t)height bitrate:(int32_t)bitrate {
    if (!(self = [super init])) return nil;
    _width = width;
    _height = height;
    struct { CMVideoCodecType codec; BOOL low; } tries[] = {
        {kCMVideoCodecType_HEVC, YES}, {kCMVideoCodecType_HEVC, NO}, {kCMVideoCodecType_H264, YES}, {kCMVideoCodecType_H264, NO},
    };
    NSArray<NSString *> *names = @[@"HEVC, low delay", @"HEVC", @"H.264, low delay", @"H.264"];
    for (NSUInteger i = 0; i < names.count && !_session; i++) {
        NSMutableDictionary *spec = [@{(__bridge id)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES} mutableCopy];
        if (@available(macOS 11.3, *)) if (tries[i].low) spec[(__bridge id)kVTVideoEncoderSpecification_EnableLowLatencyRateControl] = @YES;
        VTCompressionSessionRef made = NULL;
        if (VTCompressionSessionCreate(NULL, (int32_t)width, (int32_t)height, tries[i].codec, (__bridge CFDictionaryRef)spec,
                NULL, NULL, NULL, NULL, &made) != noErr || !made) continue;
        BOOL hevc = tries[i].codec == kCMVideoCodecType_HEVC;
        NSDictionary *wanted = @{
            (__bridge id)kVTCompressionPropertyKey_RealTime: @YES,
            (__bridge id)kVTCompressionPropertyKey_AllowFrameReordering: @NO,
            (__bridge id)kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: @YES,
            (__bridge id)kVTCompressionPropertyKey_ExpectedFrameRate: @60,
            // Key pictures only when asked for: one is as large as many others.
            (__bridge id)kVTCompressionPropertyKey_MaxKeyFrameInterval: @100000,
            (__bridge id)kVTCompressionPropertyKey_AverageBitRate: @(bitrate),
            (__bridge id)kVTCompressionPropertyKey_ProfileLevel: (__bridge id)(hevc ? kVTProfileLevel_HEVC_Main_AutoLevel : kVTProfileLevel_H264_High_AutoLevel),
            (__bridge id)kVTCompressionPropertyKey_ColorPrimaries: (__bridge id)kCMFormatDescriptionColorPrimaries_ITU_R_709_2,
            (__bridge id)kVTCompressionPropertyKey_TransferFunction: (__bridge id)kCMFormatDescriptionTransferFunction_ITU_R_709_2,
            (__bridge id)kVTCompressionPropertyKey_YCbCrMatrix: (__bridge id)kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2,
        };
        // One by one: a chip that lacks one of these still takes the others.
        [wanted enumerateKeysAndObjectsUsingBlock:^(id key, id value, __unused BOOL *stop) {
            VTSessionSetProperty(made, (__bridge CFStringRef)key, (__bridge CFTypeRef)value);
        }];
        if (VTCompressionSessionPrepareToEncodeFrames(made) != noErr) {
            VTCompressionSessionInvalidate(made);
            CFRelease(made);
            continue;
        }
        _session = made;
        _name = names[i];
    }
    return _session ? self : nil;
}
- (void)dealloc {
    if (!_session) return;
    VTCompressionSessionInvalidate(_session);
    CFRelease(_session);
}
- (void)setBitrate:(int32_t)bitrate {
    VTSessionSetProperty(_session, kVTCompressionPropertyKey_AverageBitRate, (__bridge CFTypeRef)@(bitrate));
}
- (void)finish { VTCompressionSessionCompleteFrames(_session, kCMTimeInvalid); }
- (OSStatus)encode:(CVPixelBufferRef)picture at:(uint64_t)ns key:(BOOL)key done:(VTCompressionOutputHandler)done {
    NSDictionary *options = key ? @{(__bridge id)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES} : nil;
    return VTCompressionSessionEncodeFrameWithOutputHandler(_session, picture, CMTimeMake((int64_t)(ns / 1000), 1000000),
        kCMTimeInvalid, (__bridge CFDictionaryRef)options, NULL, done);
}
@end

// Only a yes is kept: the video chip can be busy for a moment.
static BOOL can_encode(void) {
    static atomic_bool can;
    if (!atomic_load(&can) && [[OttoEncoder alloc] initWithWidth:1280 height:720 bitrate:4000000]) atomic_store(&can, true);
    return atomic_load(&can);
}

static void append_set(NSMutableData *out, const void *bytes, size_t length) {
    uint8_t size[2] = {(uint8_t)(length >> 8), (uint8_t)length};
    [out appendBytes:size length:2];
    [out appendBytes:bytes length:length];
}
// The last "parameter set" of a key picture is none: it starts with 0xFF, which no real one can, and says
// what the pictures from here on show, so the viewer never mixes two screens:
//   0xFF, u8 1 when input goes to the same target, u32 big-endian step, target
// The step grows with each Show and each new capture. So the viewer knows
// whether a picture is from before or after what it asked for.
static NSData *make_tag(NSString *target, BOOL aimed, uint32_t step) {
    uint8_t head[6] = {0xFF, aimed ? 1 : 0, (uint8_t)(step >> 24), (uint8_t)(step >> 16), (uint8_t)(step >> 8), (uint8_t)step};
    NSMutableData *tag = [NSMutableData dataWithBytes:head length:sizeof head];
    [tag appendData:[target dataUsingEncoding:NSUTF8StringEncoding] ?: NSData.data];
    return tag;
}
// Gives the picture in the form screen.h describes.
static BOOL unpack(CMSampleBufferRef sample, NSData *tag, void (^use)(const uint8_t *data, size_t length, uint8_t flags)) {
    CMBlockBufferRef body = CMSampleBufferGetDataBuffer(sample);
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    if (!body || !format) return NO;
    NSArray<NSDictionary *> *notes = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
    BOOL key = ![notes.firstObject[(__bridge id)kCMSampleAttachmentKey_NotSync] boolValue];
    BOOL hevc = CMFormatDescriptionGetMediaSubType(format) == kCMVideoCodecType_HEVC;
    uint8_t flags = (key ? OTTO_PIC_KEY : 0) | (hevc ? OTTO_PIC_HEVC : 0);
    size_t length = CMBlockBufferGetDataLength(body), whole = 0;
    char *start = NULL;
    if (!key && CMBlockBufferGetDataPointer(body, 0, &whole, NULL, &start) == kCMBlockBufferNoErr && start && whole >= length) {
        use((const uint8_t *)start, length, flags);
        return YES;
    }
    NSMutableData *out = [NSMutableData dataWithCapacity:length + 1024];
    if (key) {
        size_t count = 0;
        for (size_t i = 0; i == 0 || i < count; i++) {
            const uint8_t *set = NULL;
            size_t size = 0;
            OSStatus status = hevc
                ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format, i, &set, &size, &count, NULL)
                : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &set, &size, &count, NULL);
            if (status != noErr || !set || size > UINT16_MAX || count == 0 || count > 200) return NO;
            if (i == 0) {
                uint8_t total = (uint8_t)(count + 1);
                [out appendBytes:&total length:1];
            }
            append_set(out, set, size);
        }
        append_set(out, tag.bytes, MIN(tag.length, (NSUInteger)1024));
    }
    NSUInteger at = out.length;
    [out increaseLengthBy:length];
    if (CMBlockBufferCopyDataBytes(body, 0, length, (uint8_t *)out.mutableBytes + at) != kCMBlockBufferNoErr) return NO;
    use(out.bytes, out.length, flags);
    return YES;
}

#pragma mark - The person at this Mac

// Listens to the real mouse and keyboard on a thread of its own: a busy main
// thread would make macOS switch the listener off.
@interface OttoPerson : NSObject
@property(copy) void (^acted)(void);
- (BOOL)start;
- (void)stop;
@end
@implementation OttoPerson {
    @public
    CFMachPortRef _tap;
    atomic_bool _stopped;
    int64_t _moved;
    uint64_t _movedAt;
}
static CGEventRef person_event(__unused CGEventTapProxy proxy, CGEventType type, CGEventRef event, void *info) {
    OttoPerson *me = (__bridge OttoPerson *)info; // its thread keeps it
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        if (!atomic_load(&me->_stopped)) CGEventTapEnable(me->_tap, true);
        return event;
    }
    // Events another program made have its process number.
    if (CGEventGetIntegerValueField(event, kCGEventSourceUserData) == Ours ||
        CGEventGetIntegerValueField(event, kCGEventSourceUnixProcessID) != 0) return event;
    if (type == kCGEventMouseMoved) {
        // A knock on the desk moves the pointer a little. That is nobody.
        uint64_t now = now_ns();
        if (now - me->_movedAt > 250 * Millisecond) me->_moved = 0;
        me->_movedAt = now;
        me->_moved += llabs(CGEventGetIntegerValueField(event, kCGMouseEventDeltaX)) + llabs(CGEventGetIntegerValueField(event, kCGMouseEventDeltaY));
        if (me->_moved < 4) return event;
    }
    void (^acted)(void) = me.acted;
    if (acted && !atomic_load(&me->_stopped)) guarded(acted);
    return event;
}
- (BOOL)start {
    CGEventMask mask = 0;
    CGEventType types[] = {kCGEventLeftMouseDown, kCGEventRightMouseDown, kCGEventOtherMouseDown, kCGEventMouseMoved,
        kCGEventLeftMouseDragged, kCGEventRightMouseDragged, kCGEventOtherMouseDragged, kCGEventScrollWheel,
        kCGEventKeyDown, kCGEventFlagsChanged};
    for (size_t i = 0; i < sizeof types / sizeof *types; i++) mask |= CGEventMaskBit(types[i]);
    _tap = CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap, kCGEventTapOptionListenOnly, mask, person_event, (__bridge void *)self);
    if (!_tap) return NO;
    NSThread *thread = [[NSThread alloc] initWithBlock:^{
        CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(NULL, self->_tap, 0);
        if (source) CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
        while (source && !atomic_load(&self->_stopped)) {
            @autoreleasepool { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1, false); }
        }
        CFMachPortInvalidate(self->_tap);
        CFRelease(self->_tap);
        if (source) CFRelease(source);
    }];
    thread.name = @"Otto person";
    thread.qualityOfService = NSQualityOfServiceUserInteractive;
    [thread start];
    return YES;
}
- (void)stop {
    atomic_store(&_stopped, true);
    self.acted = nil;
}
@end

#pragma mark - One capture

@class OttoHost;

API_AVAILABLE(macos(14.0))
@interface OttoTake : NSObject <SCStreamOutput, SCStreamDelegate>
@property(weak) OttoHost *host;
@property NSUInteger number;
@property(copy) NSString *target;
@property(strong) OttoDisplay *display;
@property CGRect rect;                       // what is shown, in the desktop's coordinates
@property(copy) NSSet<NSNumber *> *pids;     // nil: the whole screen
@property pid_t app;                         // the shown app itself
@property size_t width, height;              // pixels
@property(strong) SCStream *stream;
@property uint64_t born;
- (void)stop;
- (BOOL)dropped;
- (BOOL)same:(OttoTake *)other;
- (SCStreamConfiguration *)configuration;
@end

API_AVAILABLE(macos(14.0))
@interface OttoHost : NSObject
@property(readonly) uint64_t session;
- (instancetype)initWithSession:(uint64_t)session apps:(NSArray<NSString *> *)apps;
- (void)open;
- (void)show:(NSString *)target side:(int32_t)side;
- (void)wantKey;
- (void)bitrate:(int32_t)bits;
- (void)behind:(BOOL)behind;
- (void)input:(uint32_t)number kind:(uint32_t)kind x:(float)x y:(float)y a:(int32_t)a b:(int32_t)b c:(int32_t)c d:(int32_t)d flags:(uint64_t)flags;
- (void)letGoSoon;
- (void)clipboard:(BOOL)on text:(NSString *)text;
- (void)close:(int32_t)relock;
- (void)takeOverLock;
- (void)displaysChanged;
- (void)picture:(CVPixelBufferRef)picture at:(uint64_t)ns from:(OttoTake *)take;
- (void)take:(OttoTake *)take stopped:(NSError *)error;
@end

@implementation OttoTake {
    atomic_bool _dropped;
}
- (void)stop {
    atomic_store(&_dropped, true);
    SCStream *stream = self.stream;
    self.stream = nil;
    // Stopping one that has not started yet fails; its start then stops it.
    [stream stopCaptureWithCompletionHandler:^(__unused NSError *error) { (void)stream; }];
}
- (BOOL)dropped { return atomic_load(&_dropped); }
- (void)stream:(__unused SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || self.dropped) return;
    guarded(^{
        CVImageBufferRef picture = CMSampleBufferGetImageBuffer(sample);
        NSArray<NSDictionary *> *notes = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
        NSNumber *status = notes.firstObject[SCStreamFrameInfoStatus];
        if (!picture || !status || status.integerValue != SCFrameStatusComplete) return;
        uint64_t shown = [notes.firstObject[SCStreamFrameInfoDisplayTime] unsignedLongLongValue];
        [self.host picture:picture at:shown ? mach_ns(shown) : now_ns() from:self];
    });
}
- (void)stream:(__unused SCStream *)stream didStopWithError:(NSError *)error {
    guarded(^{ [self.host take:self stopped:error]; });
}
- (BOOL)same:(OttoTake *)other {
    return [self.target isEqual:other.target] && [self.display same:other.display] &&
        (self.pids == other.pids || [self.pids isEqual:other.pids]);
}
- (SCStreamConfiguration *)configuration {
    SCStreamConfiguration *c = [SCStreamConfiguration new];
    c.width = self.width;
    c.height = self.height;
    c.sourceRect = CGRectOffset(self.rect, -self.display.frame.origin.x, -self.display.frame.origin.y);
    // A little over 60, or a 120 Hz screen gives 40 or 60 by turns.
    c.minimumFrameInterval = CMTimeMake(1, 61);
    c.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    c.colorMatrix = kCGDisplayStreamYCbCrMatrix_ITU_R_709_2;
    c.colorSpaceName = kCGColorSpaceSRGB;
    c.showsCursor = NO; // the viewer's own pointer takes its shape
    c.queueDepth = 6;
    c.scalesToFit = YES;
    // The picture is the area exactly, so a click lands where it was seen.
    c.preservesAspectRatio = NO;
    return c;
}
@end

#pragma mark - The session

// The key that types Q together with Command in the layout in use: a key code is
// a place on the keyboard, and on AZERTY another one than on QWERTY.
static CGKeyCode q_key(CGEventSourceRef source) {
    for (int i = -1; i < 128; i++) {
        CGKeyCode code = i < 0 ? 12 : (CGKeyCode)i; // where it mostly is
        CGEventRef event = CGEventCreateKeyboardEvent(source, code, true);
        if (!event) continue;
        CGEventSetFlags(event, kCGEventFlagMaskCommand);
        UniChar text[4] = {0};
        UniCharCount length = 0;
        CGEventKeyboardGetUnicodeString(event, 4, &length, text);
        CFRelease(event);
        if (length == 1 && (text[0] == 'q' || text[0] == 'Q')) return code;
    }
    return 12;
}
static void press_lock(void) {
    CGEventSourceRef source = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
    if (source) CGEventSourceSetUserData(source, Ours);
    CGKeyCode q = q_key(source);
    for (int down = 1; down >= 0; down--) {
        CGEventRef event = CGEventCreateKeyboardEvent(source, q, down != 0);
        if (!event) continue;
        CGEventSetFlags(event, kCGEventFlagMaskControl | kCGEventFlagMaskCommand);
        CGEventPost(kCGHIDEventTap, event);
        CFRelease(event);
    }
    if (source) CFRelease(source);
}
// macOS has no public call for it; the key press is for a version without this one.
static void lock_now(void) {
    static int (*lock)(void);
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        void *login = dlopen("/System/Library/PrivateFrameworks/login.framework/login", RTLD_LAZY);
        lock = login ? dlsym(login, "SACLockScreenImmediate") : NULL;
    });
    if (!lock || lock() != 0) press_lock();
}
// For otto_host_quit: when a lock was asked for that nobody has seen yet, and
// until when an unlock from afar may still come. 0: none.
static _Atomic uint64_t lockAsked, unlockUntil;
// Once it was seen locked, this is over: someone may open it again at once.
static void see_lock(uint64_t until) {
    if (screen_locked()) atomic_store(&lockAsked, 0);
    else if (now_ns() >= until) press_lock();
    else later(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), 100 * Millisecond, ^{ see_lock(until); });
}
static void lock_mac(void) {
    if (screen_locked()) return;
    atomic_store(&lockAsked, now_ns());
    lock_now();
    see_lock(now_ns() + 1200 * Millisecond);
}

// The lock a session leaves to the next one of the same computer: 0 for none,
// else its number. Whoever takes it out is the only one to act on it.
static _Atomic uint64_t owedLock;
static BOOL take_lock(uint64_t number) { return atomic_compare_exchange_strong(&owedLock, &number, 0); }
static void watch_lock(uint64_t number, uint64_t until) {
    if (atomic_load(&owedLock) != number) return;
    if (screen_locked()) {
        take_lock(number); // someone locked it: whoever unlocks it now is here
        return;
    }
    if (now_ns() >= until) {
        if (take_lock(number)) lock_mac(); // the next session never came
        return;
    }
    later(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), 250 * Millisecond, ^{ watch_lock(number, until); });
}
static void owe_lock(void) {
    static _Atomic uint64_t numbers;
    uint64_t number = atomic_fetch_add(&numbers, 1) + 1;
    atomic_store(&owedLock, number);
    watch_lock(number, now_ns() + 10 * Second);
}

static os_unfair_lock gate = OS_UNFAIR_LOCK_INIT;
static OttoHost *current API_AVAILABLE(macos(14.0));

API_AVAILABLE(macos(14.0))
static OttoHost *host_now(void) {
    os_unfair_lock_lock(&gate);
    OttoHost *host = current;
    os_unfair_lock_unlock(&gate);
    return host;
}
API_AVAILABLE(macos(14.0))
static OttoHost *host_of(uint64_t session) {
    OttoHost *host = host_now();
    return host.session == session ? host : nil;
}
// A session closed right after the password was typed: macOS takes a moment to
// unlock. next: the same computer's next session gets the lock, else lock now.
API_AVAILABLE(macos(14.0))
static void watch_unlock(BOOL next, uint64_t until) {
    if (screen_locked()) {
        BOOL more = now_ns() < until;
        atomic_store(&unlockUntil, more ? until : 0);
        if (more) later(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), 100 * Millisecond, ^{ watch_unlock(next, until); });
        return;
    }
    // First the lock, then this: otto_host_quit always finds one of the two.
    if (next) owe_lock();
    else lock_mac();
    atomic_store(&unlockUntil, 0);
    if (!next) return;
    OttoHost *host = host_now(); // it may have opened already
    if (host && atomic_exchange(&owedLock, 0)) [host takeOverLock];
}
// Connected and awake: it did not stop the capture by itself.
static BOOL display_works(CGDirectDisplayID display) {
    for (OttoDisplay *d in displays_now(nil)) if (d.number == display) return !CGDisplayIsAsleep(display);
    return NO;
}
static void displays_changed(__unused CGDirectDisplayID display, CGDisplayChangeSummaryFlags flags, __unused void *info) {
    if (flags & kCGDisplayBeginConfigurationFlag) return;
    if (@available(macOS 14.0, *)) guarded(^{ [host_now() displaysChanged]; });
}

@implementation OttoHost {
    dispatch_queue_t _control, _pictures, _input;
    NSSet<NSString *> *_allowed; // nil: every screen and app
    atomic_bool _closed;

    // control
    NSString *_want;
    int32_t _side;
    double _limit;               // the encoder's own, in pixels
    OttoTake *_live, *_next;
    NSUInteger _takes;
    uint32_t _step;              // see make_tag
    id _activity;
    uint64_t _openBy, _retryAt, _shrinkAt;
    NSArray<OttoDisplay *> *_displays;
    NSDictionary<NSNumber *, NSString *> *_names;
    NSMutableDictionary<NSNumber *, SCDisplay *> *_sources;
    NSMutableDictionary<NSNumber *, NSDictionary *> *_owners;
    NSArray<NSDictionary *> *_apps;
    BOOL _locked, _capture, _paused, _stoppedHere, _shown;
    NSString *_note, *_trouble, *_encoderName, *_sent;
    NSUInteger _failures, _beats;
    OttoPerson *_person;
    IOPMAssertionID _display, _system, _woken;

    // pictures
    OttoEncoder *_encoder;
    CVPixelBufferRef _last;
    uint64_t _lastAt, _encodedAt, _keyAt;
    NSUInteger _newest;
    NSString *_tag, *_tagAim;    // what the pictures show, and what input goes to
    uint32_t _tagStep;
    int32_t _bits;
    int _inFlight, _refine;
    NSUInteger _run;             // which encoder: a lost one may never answer
    uint64_t _triedAt;
    BOOL _needKey, _askedKey, _unsent, _armed, _noEncoder;

    // input
    CGEventSourceRef _source;
    BOOL _aimed;
    CGRect _aim;
    NSString *_aimTarget;
    NSSet<NSNumber *> *_aimPids;
    pid_t _aimApp;
    bool _keys[256], _buttons[32];
    CGPoint _at, _okAt, _owned;  // _owned: the last point of a drag inside the app
    uint64_t _okUntil, _forwardAt, _ownedAt;
    NSInteger _drags;

    // read and written by several queues
    atomic_bool _behind, _mayControl, _isLocked, _unlockedFromAfar, _tookOver, _cursorBusy;
    atomic_uint _applied;
    // On the lock screen: when the password was sent from afar, 0 for never. After
    // an unlock in doubt: until when an act of the person here shows it was theirs.
    _Atomic uint64_t _sentAt, _doubtUntil;
    _Atomic uint64_t _pausedUntil, _personAt, _inputAt;
    atomic_int _front;
    atomic_uint _stopAsked;      // the display of a Stop Sharing that is being checked
    atomic_bool _stopStands;     // it was the person

    // main
    NSMutableArray *_watching;
    OttoClip *_clip;
    NSData *_cursorPixels;
    NSPoint _cursorHot;
}

- (instancetype)initWithSession:(uint64_t)session apps:(NSArray<NSString *> *)apps {
    if (!(self = [super init])) return nil;
    _session = session;
    _allowed = apps ? [NSSet setWithArray:apps] : nil;
    _control = serial("otto.screen.control");
    _pictures = serial("otto.screen.pictures");
    _input = serial("otto.screen.input");
    _limit = 8192;
    _bits = 12000000;
    _sources = [NSMutableDictionary new];
    _owners = [NSMutableDictionary new];
    _names = @{};
    _apps = @[];
    _displays = @[];
    _watching = [NSMutableArray new];
    _source = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
    if (_source) {
        CGEventSourceSetUserData(_source, Ours);
        // Else macOS holds back the real mouse for a moment after each of ours.
        CGEventSourceSetLocalEventsSuppressionInterval(_source, 0);
    }
    return self;
}
- (void)dealloc {
    if (_last) CVPixelBufferRelease(_last);
    if (_source) CFRelease(_source);
}

- (void)open {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        run_on(dispatch_get_main_queue(), ^{ CGDisplayRegisterReconfigurationCallback(displays_changed, NULL); });
    });
    run_on(_control, ^{
        if (atomic_load(&self->_closed)) return;
        [self power:YES];
        self->_locked = screen_locked();
        atomic_store(&self->_isLocked, self->_locked);
        if (self->_locked) [self forgetLock];
        [self beat];
    });
    run_on(dispatch_get_main_queue(), ^{ [self watch]; });
}

- (void)takeOverLock {
    atomic_store(&_tookOver, true);
    atomic_store(&_unlockedFromAfar, true);
}
- (void)forgetLock {
    atomic_store(&_tookOver, false);
    atomic_store(&_unlockedFromAfar, false);
}
// Return, Enter and a click send the password. Other keys only wake the screen.
- (void)sentPassword { if (atomic_load(&_isLocked)) atomic_store(&_sentAt, now_ns()); }
// Also in the moment before the control queue has seen it.
- (BOOL)owesLock {
    if (screen_locked()) return NO;
    return atomic_load(&_unlockedFromAfar) ||
        (atomic_load(&_isLocked) && otto_unlock_who(atomic_load(&_sentAt), atomic_load(&_personAt), now_ns()) == 1);
}

// relock: see screen.h.
- (void)close:(int32_t)relock {
    if (atomic_exchange(&_closed, true)) return;
    // A lock taken over is not lost with a session that has none of its own.
    if (relock == 0 && atomic_load(&_tookOver)) relock = 2;
    BOOL owes = relock != 0 && self.owesLock;
    uint64_t until = atomic_load(&_isLocked) ? otto_unlock_until(atomic_load(&_sentAt), atomic_load(&_personAt), now_ns()) : 0;
    if (relock != 0 && !owes && until) watch_unlock(relock == 2, until);
    // Before this returns, as the next session opens right after.
    if (owes && relock == 2) owe_lock();
    // The app may be quitting: what is held is let go of before this returns.
    dispatch_block_t last = dispatch_block_create(0, ^{ guarded(^{
        [self letGo];
        if (owes && relock != 2) lock_mac();
    }); });
    dispatch_async(_input, last);
    // A person's Stop wins over a viewer that closes and opens again, so it is
    // reported before this returns.
    CGDirectDisplayID asked = atomic_load(&_stopAsked);
    if (atomic_load(&_stopStands) || (asked && display_works(asked))) otto_host_stopped(_session);
    long late = dispatch_block_wait(last, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(300 * Millisecond)));
    if (late && owes && relock != 2) lock_mac();
    run_on(_control, ^{
        [self drop];
        [self->_person stop];
        self->_person = nil;
        [self power:NO];
    });
    run_on(_pictures, ^{
        self->_encoder = nil;
        if (self->_last) CVPixelBufferRelease(self->_last);
        self->_last = NULL;
    });
    run_on(dispatch_get_main_queue(), ^{
        for (void (^forget)(void) in self->_watching) forget();
        [self->_watching removeAllObjects];
        [self->_clip turn:NO existing:NO];
        self->_clip = nil;
    });
}

// Wakes the display and keeps this Mac awake while someone uses it from afar.
- (void)power:(BOOL)hold {
    if (hold) {
        // Otherwise macOS slows the timers of an app nobody looks at. Sleep has
        // its own assertions here, which stays_awake can tell apart.
        if (!_activity) _activity = [NSProcessInfo.processInfo beginActivityWithOptions:
            NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical reason:PowerName];
        CFStringRef name = (__bridge CFStringRef)PowerName;
        IOPMAssertionDeclareUserActivity(name, kIOPMUserActiveLocal, &_woken);
        if (!_display) IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleDisplaySleep, kIOPMAssertionLevelOn, name, &_display);
        if (!_system) IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleSystemSleep, kIOPMAssertionLevelOn, name, &_system);
        return;
    }
    if (_activity) [NSProcessInfo.processInfo endActivity:_activity];
    _activity = nil;
    IOPMAssertionID *all[] = {&_display, &_system, &_woken};
    for (int i = 0; i < 3; i++) {
        if (*all[i]) IOPMAssertionRelease(*all[i]);
        *all[i] = 0;
    }
}

#pragma mark Watching this Mac (main thread)

- (void)watch {
    if (atomic_load(&_closed)) return;
    __weak OttoHost *weak = self;
    NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
    void (^listen)(NSNotificationName, void (^)(OttoHost *, NSNotification *)) = ^(NSNotificationName name, void (^run)(OttoHost *, NSNotification *)) {
        id token = [center addObserverForName:name object:nil queue:nil usingBlock:^(NSNotification *note) {
            OttoHost *host = weak;
            if (host) guarded(^{ run(host, note); });
        }];
        [self->_watching addObject:[^{ [center removeObserver:token]; } copy]];
    };
    listen(NSWorkspaceDidActivateApplicationNotification, ^(OttoHost *host, NSNotification *note) {
        NSRunningApplication *app = note.userInfo[NSWorkspaceApplicationKey];
        // What was copied until now came from the app that was in front.
        guarded(^{ [host->_clip look]; });
        atomic_store(&host->_front, app.processIdentifier);
    });
    for (NSNotificationName name in @[NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
            NSWorkspaceDidUnhideApplicationNotification, NSWorkspaceDidHideApplicationNotification,
            NSWorkspaceScreensDidWakeNotification, NSWorkspaceActiveSpaceDidChangeNotification]) {
        listen(name, ^(OttoHost *host, __unused NSNotification *note) { [host lookSoon]; });
    }
    atomic_store(&_front, NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier);
    // Without "deliver immediately" macOS keeps these back while Otto is not in front.
    NSDistributedNotificationCenter *system = NSDistributedNotificationCenter.defaultCenter;
    for (NSString *name in @[@"com.apple.screenIsLocked", @"com.apple.screenIsUnlocked"]) {
        [system addObserver:self selector:@selector(lockChanged:) name:name object:nil
            suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
    }
    [_watching addObject:[^{ OttoHost *host = weak; if (host) [system removeObserver:host]; } copy]];
    [self readNames];
    [self readCursor];
}
- (void)lockChanged:(__unused NSNotification *)note { [self lookSoon]; }
- (void)lookSoon {
    run_on(_control, ^{
        [self->_owners removeAllObjects]; // a process number can be used again
        self->_retryAt = 0;
        [self look];
    });
}
- (void)displaysChanged {
    run_on(_control, ^{
        [self->_sources removeAllObjects];
        self->_retryAt = 0;
        [self look];
    });
    run_on(dispatch_get_main_queue(), ^{ [self readNames]; });
    // AppKit learns the name of a new display a moment later.
    later(dispatch_get_main_queue(), 500 * Millisecond, ^{ [self readNames]; });
}
- (void)readNames {
    if (atomic_load(&_closed)) return;
    NSMutableDictionary *names = [NSMutableDictionary new];
    for (NSScreen *screen in NSScreen.screens) {
        NSNumber *number = screen.deviceDescription[@"NSScreenNumber"];
        if (number) names[@(number.unsignedIntValue)] = plain(screen.localizedName);
    }
    run_on(_control, ^{
        if ([self->_names isEqual:names]) return;
        self->_names = names;
        [self look];
    });
}

// The pointer's shape, ten times a second while it is used from afar.
- (void)followCursor {
    if (atomic_exchange(&_cursorBusy, true)) return;
    later(dispatch_get_main_queue(), 100 * Millisecond, ^{
        atomic_store(&self->_cursorBusy, false);
        if (atomic_load(&self->_closed)) return;
        [self readCursor];
        if (now_ns() - atomic_load(&self->_inputAt) < 2 * Second) [self followCursor];
    });
}
- (void)readCursor {
    if (atomic_load(&_closed)) return;
    NSCursor *cursor = NSCursor.currentSystemCursor;
    NSImage *image = cursor.image;
    NSSize size = image.size;
    if (size.width < 1 || size.height < 1 || size.width > 256 || size.height > 256) return;
    NSAffineTransform *twice = [NSAffineTransform transform];
    [twice scaleBy:2];
    NSRect rect = NSMakeRect(0, 0, size.width, size.height);
    CGImageRef picture = [image CGImageForProposedRect:&rect context:nil hints:@{NSImageHintCTM: twice}];
    if (!picture) return;
    NSData *pixels = CFBridgingRelease(CGDataProviderCopyData(CGImageGetDataProvider(picture)));
    NSPoint hot = cursor.hotSpot;
    if (!pixels || ([pixels isEqual:_cursorPixels] && NSEqualPoints(hot, _cursorHot))) return;
    NSData *png = [[[NSBitmapImageRep alloc] initWithCGImage:picture] representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    if (!png.length || png.length > 200 * 1024) return;
    _cursorPixels = pixels;
    _cursorHot = hot;
    NSString *text = json(@{@"kind": @"cursor", @"png": [png base64EncodedStringWithOptions:0], @"hot_x": @(hot.x), @"hot_y": @(hot.y),
        @"width": @(size.width), @"height": @(size.height)});
    if (text) otto_host_cursor(_session, text.UTF8String);
}

- (void)clipboard:(BOOL)on text:(NSString *)text {
    run_on(dispatch_get_main_queue(), ^{
        if (atomic_load(&self->_closed)) return;
        if (!self->_clip) {
            uint64_t session = self->_session;
            self->_clip = [[OttoClip alloc] initWithSend:^(NSString *copied) { otto_host_copied(session, copied.UTF8String); }
                inFront:^BOOL { return YES; }];
            __weak OttoHost *weak = self;
            if (self->_allowed) self->_clip.mayLeave = ^BOOL {
                OttoHost *host = weak;
                if (!host) return NO;
                NSString *front = [NSRunningApplication runningApplicationWithProcessIdentifier:atomic_load(&host->_front)].bundleIdentifier;
                return front && [host->_allowed containsObject:front];
            };
        }
        if (on && text) [self->_clip put:text];
        [self->_clip turn:on existing:NO];
    });
}

#pragma mark What is shown (control queue)

// Once a second, and four times while an app is followed. Also what brings
// everything back after an error, so no single notification has to be trusted.
- (void)beat {
    if (atomic_load(&_closed)) return;
    BOOL app = [_want hasPrefix:@"app:"] || _live.pids || _next.pids;
    if (!app || _beats % 4 == 0) [self look];
    else [self resolve];
    _beats++;
    __weak OttoHost *weak = self;
    later(_control, app ? 250 * Millisecond : Second, ^{ [weak beat]; });
}

- (void)look {
    if (atomic_load(&_closed)) return;
    _displays = displays_now(_names);
    _capture = CGPreflightScreenCaptureAccess();
    BOOL control = control_allowed(NO);
    atomic_store(&_mayControl, control);
    if (control && !_person) {
        OttoPerson *person = [OttoPerson new];
        __weak OttoHost *weak = self;
        person.acted = ^{ [weak personActed]; };
        if ([person start]) _person = person;
    }
    [self readApps];
    BOOL locked = screen_locked();
    if (locked != _locked) {
        _locked = locked;
        _retryAt = 0;
        atomic_store(&_isLocked, locked);
        uint64_t sent = atomic_exchange(&_sentAt, 0), now = now_ns();
        atomic_store(&_doubtUntil, 0);
        if (locked) [self forgetLock];
        else {
            int32_t who = otto_unlock_who(sent, atomic_load(&_personAt), now);
            if (who) atomic_store(&_unlockedFromAfar, true);
            if (who == 2) atomic_store(&_doubtUntil, now + 10 * Second);
        }
    }
    // A display that sleeps, or a macOS that hangs, gives no first picture. The
    // very first one may have to wait for a question macOS asks there.
    if (_next && now_ns() - _next.born > (_shown ? 4 : 20) * Second) [self failed:_next error:nil];
    [self resolve];
    run_on(dispatch_get_main_queue(), ^{ [self readCursor]; });
}

- (NSDictionary *)owner:(pid_t)pid {
    NSDictionary *known = _owners[@(pid)];
    if (known) return known;
    NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
    known = @{@"id": app.bundleIdentifier ?: @"", @"name": plain(app.localizedName ?: @""),
        @"regular": @(app.activationPolicy == NSApplicationActivationPolicyRegular)};
    _owners[@(pid)] = known;
    return known;
}
// Windows on another Space count too: a full-screen app has no other.
- (void)readApps {
    NSMutableDictionary<NSString *, NSDictionary *> *found = [NSMutableDictionary new];
    for (NSDictionary *window in windows_now(YES)) {
        if ([window[(__bridge id)kCGWindowLayer] intValue] != 0 || !window_seen(window)) continue;
        CGRect frame = window_frame(window);
        pid_t pid = window_owner(window);
        if (CGRectIsNull(frame) || frame.size.width <= 200 || frame.size.height <= 150 || pid == getpid()) continue;
        NSDictionary *owner = [self owner:pid];
        NSString *bundle = owner[@"id"], *name = owner[@"name"];
        if (!bundle.length || !name.length || ![owner[@"regular"] boolValue]) continue;
        if (_allowed && ![_allowed containsObject:bundle]) continue;
        found[bundle] = @{@"id": [@"app:" stringByAppendingString:bundle], @"name": name};
    }
    _apps = [found.allValues sortedArrayUsingComparator:^NSComparisonResult(NSDictionary *a, NSDictionary *b) {
        NSComparisonResult order = [a[@"name"] localizedCaseInsensitiveCompare:b[@"name"]];
        return order == NSOrderedSame ? [a[@"id"] compare:b[@"id"]] : order;
    }];
}
- (NSString *)nameOf:(NSString *)bundle {
    for (NSDictionary *app in _apps) if ([[app[@"id"] substringFromIndex:4] isEqual:bundle]) return app[@"name"];
    NSString *name = [NSRunningApplication runningApplicationsWithBundleIdentifier:bundle].firstObject.localizedName;
    return name.length ? plain(name) : @"That app";
}

- (void)show:(NSString *)target side:(int32_t)side {
    run_on(_control, ^{
        if (atomic_load(&self->_closed)) return;
        self->_want = target;
        self->_side = side;
        self->_openBy = now_ns() + 2 * Second;
        self->_retryAt = 0;
        self->_failures = 0;
        self->_sent = nil; // answer even when nothing changes
        if (self->_stoppedHere) { [self tell]; return; }
        self->_trouble = nil;
        IOPMAssertionDeclareUserActivity((__bridge CFStringRef)PowerName, kIOPMUserActiveLocal, &self->_woken);
        if ([target hasPrefix:@"app:"] && !self->_locked) {
            NSString *bundle = [target substringFromIndex:4];
            pid_t pid = [NSRunningApplication runningApplicationsWithBundleIdentifier:bundle].firstObject.processIdentifier;
            if (pid > 0 && pid != getpid() && (!self->_allowed || [self->_allowed containsObject:bundle])) {
                dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ guarded(^{ bring_forward(pid, YES); }); });
            }
        }
        self->_step++;
        [self look];
        if (!self->_next) {
            [self aim:self->_live]; // brings the new step to the pictures
            [self wantKey]; // already shown: one whole picture of it
        }
    });
}

- (OttoTake *)takeOf:(OttoDisplay *)display rect:(CGRect)rect target:(NSString *)target {
    OttoTake *take = [OttoTake new];
    take.target = target;
    take.display = display;
    take.rect = rect;
    double width = rect.size.width * display.scale, height = rect.size.height * display.scale;
    double most = MIN(_limit, _side > 0 ? MAX(_side, 640) : 8192), k = MIN(1, most / MAX(width, height));
    take.width = MAX((size_t)64, (size_t)(width * k) & ~(size_t)1);
    take.height = MAX((size_t)64, (size_t)(height * k) & ~(size_t)1);
    return take;
}

// The app's windows, menus and dialogs, on the display that has most of them.
- (OttoTake *)takeOfApp:(NSString *)bundle {
    NSMutableSet<NSNumber *> *pids = [NSMutableSet new];
    pid_t main = 0;
    for (NSRunningApplication *app in [NSRunningApplication runningApplicationsWithBundleIdentifier:bundle]) {
        if (app.processIdentifier <= 0) continue;
        if (!main) main = app.processIdentifier;
        [pids addObject:@(app.processIdentifier)];
    }
    if (!main) return nil;
    NSArray<NSDictionary *> *windows = windows_now(NO);
    // A file dialog belongs to a process of macOS. Another app's stays out.
    for (NSDictionary *window in windows) {
        pid_t pid = window_owner(window);
        if ([pids containsObject:@(pid)] || ![[self owner:pid][@"id"] containsString:@"openAndSavePanelService"]) continue;
        pid_t boss = works_for(pid);
        if (boss > 0 && boss != pid ? [pids containsObject:@(boss)] : !_allowed) [pids addObject:@(pid)];
    }
    CGRect all = CGRectNull;
    for (NSDictionary *window in windows) {
        if (![pids containsObject:@(window_owner(window))] || !window_seen(window)) continue;
        CGRect frame = window_frame(window);
        if (CGRectIsNull(frame) || frame.size.width < 40 || frame.size.height < 20) continue;
        all = CGRectUnion(all, frame);
    }
    if (CGRectIsNull(all)) return nil;
    OttoDisplay *best = nil;
    double most = 0;
    for (OttoDisplay *display in _displays) {
        double part = area(CGRectIntersection(all, display.frame));
        // Stay with the shown display when it is about even.
        if ([display same:(_next ?: _live).display]) part *= 1.2;
        if (part > most) { most = part; best = display; }
    }
    if (!best) return nil;
    CGRect rect = CGRectIntersection(CGRectIntegral(CGRectIntersection(all, best.frame)), best.frame);
    if (CGRectIsEmpty(rect)) return nil;
    OttoTake *take = [self takeOf:best rect:rect target:[@"app:" stringByAppendingString:bundle]];
    take.pids = pids;
    take.app = main;
    return take;
}

// What to show now, and why when it is not what was asked for.
- (OttoTake *)plan:(NSString **)note wait:(BOOL *)wait {
    if (_locked && _allowed) {
        *note = @"That Mac is locked. Someone has to unlock it there.";
        return nil;
    }
    if (!_displays.count) {
        *note = @"That Mac has no screen on. Open its lid or connect a display.";
        return nil;
    }
    NSString *why = nil, *instead = @"Showing the main screen.";
    if ([_want hasPrefix:@"app:"]) {
        NSString *bundle = [_want substringFromIndex:4];
        if (_allowed && ![_allowed containsObject:bundle]) why = @"That app may not be shown from there.";
        else if (_locked) {
            why = @"That Mac is locked. Type its password to go on.";
            instead = nil;
        }
        else {
            OttoTake *take = [self takeOfApp:bundle];
            if (take) return take;
            // It may still be opening its window.
            if (now_ns() < _openBy) { *wait = YES; return nil; }
            why = [NSString stringWithFormat:@"%@ has no open window there.", [self nameOf:bundle]];
        }
    } else if (_allowed) {
        if (_want.length) why = @"Only some apps of that Mac may be shown.";
    } else {
        for (OttoDisplay *display in _displays) if ([display.target isEqual:_want])
            return [self takeOf:display rect:display.frame target:display.target];
        if (_want.length) why = @"That screen is not connected any more.";
    }
    if (_allowed) {
        for (NSDictionary *app in _apps) {
            OttoTake *take = [self takeOfApp:[app[@"id"] substringFromIndex:4]];
            if (!take) continue;
            *note = why ? [NSString stringWithFormat:@"%@ Showing %@.", why, app[@"name"]] : nil;
            return take;
        }
        *note = why ?: @"None of the apps you may use is open on that Mac.";
        return nil;
    }
    OttoDisplay *main = _displays.firstObject;
    for (OttoDisplay *display in _displays) if (display.primary) main = display;
    *note = why && instead ? [NSString stringWithFormat:@"%@ %@", why, instead] : why;
    return [self takeOf:main rect:main.frame target:main.target];
}

- (void)resolve {
    if (atomic_load(&_closed)) return;
    if (_stoppedHere || !_want) { [self tell]; return; }
    NSString *note = nil;
    BOOL wait = NO;
    OttoTake *plan = [self plan:&note wait:&wait];
    if (wait) { [self tell]; return; }
    _note = note;
    OttoTake *now = _next ?: _live;
    if (!plan) [self drop];
    else if (now && [now same:plan]) [self reshape:now to:plan];
    else if (now_ns() >= _retryAt) [self begin:plan];
    [self tell];
}

- (void)drop {
    [_next stop];
    [_live stop];
    _next = _live = nil;
    [self aim:nil];
    // Nothing may be shown now, also not the last picture once more.
    run_on(_pictures, ^{
        if (self->_last) CVPixelBufferRelease(self->_last);
        self->_last = NULL;
        self->_unsent = NO;
    });
}

// The new capture starts beside the old one, which stops at its first picture.
- (void)begin:(OttoTake *)take {
    [_next stop];
    take.number = ++_takes;
    _step++;
    take.host = self;
    take.born = now_ns();
    _next = take;
    _shrinkAt = 0;
    [self aim:take];
    SCDisplay *source = take.pids ? nil : _sources[@(take.display.number)];
    if (source && CGRectEqualToRect(source.frame, take.display.frame)) {
        [self start:take on:source apps:nil];
        return;
    }
    __weak OttoHost *weak = self;
    dispatch_queue_t control = _control;
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
        completionHandler:^(SCShareableContent *content, NSError *error) {
            run_on(control, ^{ [weak found:content for:take error:error]; });
        }];
}
- (void)found:(SCShareableContent *)content for:(OttoTake *)take error:(NSError *)error {
    if (atomic_load(&_closed) || _next != take) return;
    [_sources removeAllObjects];
    for (SCDisplay *display in content.displays) _sources[@(display.displayID)] = display;
    SCDisplay *source = _sources[@(take.display.number)];
    if (!source) { [self failed:take error:error]; return; }
    NSMutableArray<SCRunningApplication *> *apps = take.pids ? [NSMutableArray new] : nil;
    for (SCRunningApplication *app in content.applications)
        if ([take.pids containsObject:@(app.processID)]) [apps addObject:app];
    if (apps && !apps.count) { [self failed:take error:nil]; return; }
    [self start:take on:source apps:apps];
}
- (void)start:(OttoTake *)take on:(SCDisplay *)source apps:(NSArray<SCRunningApplication *> *)apps {
    SCContentFilter *filter = apps
        ? [[SCContentFilter alloc] initWithDisplay:source includingApplications:apps exceptingWindows:@[]]
        : [[SCContentFilter alloc] initWithDisplay:source excludingWindows:@[]];
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:take.configuration delegate:take];
    NSError *error = nil;
    if (!stream || ![stream addStreamOutput:take type:SCStreamOutputTypeScreen sampleHandlerQueue:_pictures error:&error]) {
        [self failed:take error:error];
        return;
    }
    take.stream = stream;
    __weak OttoHost *weak = self;
    dispatch_queue_t control = _control;
    [stream startCaptureWithCompletionHandler:^(NSError *failure) {
        run_on(control, ^{
            // Replaced while it was starting, when it could not be stopped yet.
            if (take.dropped) [stream stopCaptureWithCompletionHandler:nil];
            else if (failure) [weak failed:take error:failure];
        });
    }];
}
// Its first picture is on the way to the encoder.
- (void)arrived:(OttoTake *)take {
    if (atomic_load(&_closed) || _next != take) return;
    [_live stop];
    _live = take;
    _next = nil;
    _shown = YES;
    _failures = 0;
    _trouble = nil;
    [self tell];
}
- (void)take:(OttoTake *)take stopped:(NSError *)error {
    [self noteStop:take error:error]; // now: a close may come before the queue gets there
    run_on(_control, ^{ [self failed:take error:error]; });
}
// Any queue. One this side stopped itself does not count, nor one on a locked
// Mac: nobody can reach the menu bar there.
- (void)noteStop:(OttoTake *)take error:(NSError *)error {
    if (take.dropped || ![error.domain isEqual:SCStreamErrorDomain] || error.code != SCStreamErrorUserStopped || screen_locked()) return;
    atomic_store(&_stopAsked, take.display.number);
}
- (void)failed:(OttoTake *)take error:(NSError *)error {
    if (atomic_load(&_closed) || (take != _next && take != _live)) return;
    [self noteStop:take error:error];
    [take stop];
    if (take == _next) _next = nil;
    if (take == _live) _live = nil;
    [self aim:_next ?: _live];
    BOOL ours = [error.domain isEqual:SCStreamErrorDomain];
    if (ours && error.code == SCStreamErrorUserStopped && atomic_load(&_stopAsked)) {
        // Someone here used Stop Sharing in the menu bar. That is final, so be
        // sure that it is not a display that just went away or to sleep.
        _stoppedHere = YES;
        [self drop];
        [self tell];
        __weak OttoHost *weak = self;
        later(_control, Second, ^{ [weak checkStop]; });
        return;
    }
    BOOL refused = ours && error.code == SCStreamErrorUserDeclined;
    _failures++;
    _retryAt = now_ns() + (refused || _failures > 5 ? 3 : 1) * Second;
    // One failure is usual while a display comes or goes.
    if (refused || !_capture) _trouble = @"macOS on that Mac does not let Otto see the screen. Allow Screen Recording for Otto there.";
    else if (_failures > 1) _trouble = @"That Mac gives no picture of this screen. Trying again.";
    [self tell];
    __weak OttoHost *weak = self;
    later(_control, _retryAt - now_ns() + Millisecond, ^{ [weak look]; });
}
- (void)checkStop {
    if (atomic_load(&_closed)) return; // close did it
    if (display_works(atomic_load(&_stopAsked))) {
        atomic_store(&_stopStands, true);
        _trouble = @"Someone at that Mac stopped sharing the screen.";
        [self tell];
        otto_host_stopped(_session);
        return;
    }
    atomic_store(&_stopAsked, 0);
    _stoppedHere = NO;
    _retryAt = 0;
    [self look];
}
// The app's window moved, grew or opened a menu beside itself. Growing is
// followed at once; shrinking a second later, or each menu would do it twice.
- (void)reshape:(OttoTake *)take to:(OttoTake *)plan {
    if (CGRectEqualToRect(take.rect, plan.rect) && take.width == plan.width && take.height == plan.height) {
        _shrinkAt = 0;
        return;
    }
    if (!CGRectEqualToRect(take.rect, plan.rect) && CGRectContainsRect(take.rect, plan.rect)) {
        if (!_shrinkAt) _shrinkAt = now_ns() + Second;
        if (now_ns() < _shrinkAt) return;
    }
    _shrinkAt = 0;
    // One that is starting takes no change. The next look comes back to it.
    if (take == _next && take.stream) return;
    take.rect = plan.rect;
    take.width = plan.width;
    take.height = plan.height;
    [self aim:take];
    __weak OttoHost *weak = self;
    dispatch_queue_t control = _control;
    [take.stream updateConfiguration:take.configuration completionHandler:^(NSError *error) {
        if (error) run_on(control, ^{ if (!take.dropped) [weak failed:take error:error]; });
    }];
}

- (void)tell {
    if (atomic_load(&_closed)) return;
    NSMutableArray *screens = [NSMutableArray new];
    if (!_allowed) for (OttoDisplay *d in _displays) {
        [screens addObject:@{@"id": d.target, @"name": d.name, @"x": @(d.frame.origin.x), @"y": @(d.frame.origin.y),
            @"width": @(d.frame.size.width), @"height": @(d.frame.size.height), @"main": @(d.primary)}];
    }
    NSString *text = json(@{
        @"screens": screens, @"apps": _displays.count ? _apps : @[], @"showing": _live.target ?: @"", @"width": @(_live.width), @"height": @(_live.height),
        @"locked": @(_locked), @"can_control": @((BOOL)atomic_load(&_mayControl)), @"can_capture": @(_capture), @"paused": @(_paused),
        @"note": (id)_trouble ?: (id)_note ?: (id)NSNull.null, @"encoder": _encoderName ?: @"",
    });
    if (!text || [text isEqual:_sent]) return;
    _sent = text;
    otto_host_state(_session, text.UTF8String);
}

#pragma mark Pictures (their own queue)

- (void)picture:(CVPixelBufferRef)picture at:(uint64_t)ns from:(OttoTake *)take {
    if (atomic_load(&_closed) || take.number < _newest) return;
    if (take.number > _newest) {
        _newest = take.number;
        _tag = take.target;
        _needKey = YES;
        run_on(_control, ^{ [self arrived:take]; });
    }
    CVPixelBufferRetain(picture);
    if (_last) CVPixelBufferRelease(_last);
    _last = picture;
    _lastAt = ns;
    _unsent = YES;
    _refine = 4;
    [self encode:NO];
    [self arm];
}
- (void)encode:(BOOL)again {
    // Late pictures are dropped here, before encoding, so delay cannot pile up.
    if (!_last || atomic_load(&_closed) || atomic_load(&_behind)) return;
    uint64_t now = now_ns();
    if (_inFlight > 2) {
        if (now - _encodedAt < Second) return;
        [self loseEncoder];
    }
    size_t width = CVPixelBufferGetWidth(_last), height = CVPixelBufferGetHeight(_last);
    if (!_encoder || _encoder.width != width || _encoder.height != height) {
        if (_noEncoder && now - _triedAt < (width > 1920 ? 1 : 5) * Second) return; // a smaller size is on its way
        _triedAt = now;
        [_encoder finish];
        [self loseEncoder];
        _encoder = [[OttoEncoder alloc] initWithWidth:width height:height bitrate:_bits];
        [self encoderChanged:_encoder.name];
        if (!_encoder) { _noEncoder = YES; return; }
        _noEncoder = NO;
        now = now_ns();
    }
    // The viewer asks until a key picture arrives. One round trip needs one.
    BOOL key = _needKey || (_askedKey && now - _keyAt > 150 * Millisecond);
    uint64_t shown = _lastAt, session = _session;
    uint32_t input = atomic_load(&_applied);
    NSData *tag = make_tag(_tag, [_tag isEqual:_tagAim], _tagStep);
    // One that was sent before says nothing about the delay.
    uint8_t refined = again || !_unsent ? OTTO_PIC_REFINED : 0;
    dispatch_queue_t queue = _pictures;
    NSUInteger run = _run;
    OSStatus status = [_encoder encode:_last at:now key:key done:^(OSStatus result, __unused VTEncodeInfoFlags info, CMSampleBufferRef sample) {
        __block BOOL sent = NO;
        guarded(^{
            if (result != noErr || !sample || atomic_load(&self->_closed)) return;
            uint64_t done = now_ns(), took = done > shown ? (done - shown) / 1000 : 0;
            sent = unpack(sample, tag, ^(const uint8_t *data, size_t length, uint8_t flags) {
                otto_host_picture(session, data, length, flags | refined, shown, (uint32_t)MIN(took, UINT32_MAX), input);
            });
        });
        run_on(queue, ^{
            if (run != self->_run) return;
            self->_inFlight--;
            // The encoder may leave a picture out to keep its rate. A pass that
            // only sharpens is not missed.
            if (sent || (again && !key)) return;
            if (key) self->_needKey = YES;
            self->_unsent = YES;
            [self arm];
        });
    }];
    if (status != noErr) {
        // Lost, for example after this Mac slept: the next one starts anew.
        [self loseEncoder];
        _unsent = YES;
        return;
    }
    _inFlight++;
    _encodedAt = now;
    _unsent = NO;
    if (key) {
        _keyAt = now;
        _needKey = _askedKey = NO;
    }
}
- (void)loseEncoder {
    _encoder = nil;
    _run++;
    _inFlight = 0;
    _needKey = YES;
}
- (void)encoderChanged:(NSString *)name {
    run_on(_control, ^{
        if (name) self->_encoderName = name;
        else if (self->_limit > 1920) self->_limit = 1920; // older chips stop at 4096 pixels
        else self->_trouble = @"The video chip of that Mac cannot send its screen.";
        [self resolve];
    });
}
// Work left for a picture that does not change: send it if it was dropped, a
// key picture if one is wanted, then a few passes that make text sharp.
- (void)arm {
    if (_armed || atomic_load(&_closed)) return;
    _armed = YES;
    __weak OttoHost *weak = self;
    later(_pictures, 50 * Millisecond, ^{ [weak finishStill]; });
}
- (void)finishStill {
    _armed = NO;
    if (!_last || atomic_load(&_closed)) return;
    if (now_ns() - _encodedAt > 80 * Millisecond) {
        if (_unsent || _needKey || _askedKey) [self encode:NO];
        else if (_refine > 0) {
            _refine--;
            [self encode:YES];
        }
    }
    if (_unsent || _needKey || _askedKey || _refine > 0) [self arm];
}
- (void)wantKey {
    run_on(_pictures, ^{
        self->_askedKey = YES;
        self->_refine = 4;
        [self finishNow];
    });
}
- (void)finishNow {
    if (!_last) return;
    [self encode:NO];
    [self arm];
}
- (void)bitrate:(int32_t)bits {
    run_on(_pictures, ^{
        self->_bits = MIN(MAX(bits, 500000), 100000000);
        [self->_encoder setBitrate:self->_bits];
    });
}
- (void)behind:(BOOL)behind {
    if (atomic_exchange(&_behind, behind) == behind || behind) return;
    run_on(_pictures, ^{ if (self->_unsent) [self finishNow]; });
}

#pragma mark Input (its own queue)

- (void)aim:(OttoTake *)take {
    NSString *target = take.target;
    CGRect rect = take.rect;
    NSSet<NSNumber *> *pids = take.pids;
    pid_t app = take.app;
    uint32_t step = _step;
    run_on(_pictures, ^{
        self->_tagAim = target;
        self->_tagStep = step;
    });
    run_on(_input, ^{
        if (self->_aimTarget && ![self->_aimTarget isEqual:target]) [self letGo];
        self->_aimed = target != nil;
        self->_aimTarget = target;
        self->_aim = rect;
        self->_aimPids = pids;
        self->_aimApp = app;
        self->_okUntil = 0;
    });
}
- (void)letGoSoon { run_on(_input, ^{ [self letGo]; }); }

- (void)personActed {
    uint64_t now = now_ns();
    atomic_store(&_personAt, now);
    atomic_store(&_sentAt, 0);
    if (now < atomic_exchange(&_doubtUntil, 0)) [self forgetLock];
    BOOL first = atomic_exchange(&_pausedUntil, now + Second) < now;
    if (!first) return;
    run_on(_input, ^{ [self letGo]; });
    run_on(_control, ^{
        self->_paused = YES;
        [self tell];
        [self resumeWhenQuiet];
    });
}
- (void)resumeWhenQuiet {
    uint64_t now = now_ns(), until = atomic_load(&_pausedUntil);
    if (now >= until) {
        _paused = NO;
        [self tell];
        return;
    }
    __weak OttoHost *weak = self;
    later(_control, until - now + Millisecond, ^{ [weak resumeWhenQuiet]; });
}

- (void)input:(uint32_t)number kind:(uint32_t)kind x:(float)x y:(float)y a:(int32_t)a b:(int32_t)b c:(int32_t)c d:(int32_t)d flags:(uint64_t)flags {
    run_on(_input, ^{
        if (atomic_load(&self->_closed)) return;
        [self apply:kind x:x y:y a:a b:b c:c d:d flags:flags];
        atomic_store(&self->_applied, number);
        atomic_store(&self->_inputAt, now_ns());
        [self followCursor];
    });
}
- (void)apply:(uint32_t)kind x:(float)x y:(float)y a:(int32_t)a b:(int32_t)b c:(int32_t)c d:(int32_t)d flags:(uint64_t)flags {
    if (!_aimed || !atomic_load(&_mayControl) || now_ns() < atomic_load(&_pausedUntil)) return;
    if (!isfinite(x) || !isfinite(y)) return;
    // The last point of a display, not the first one of its neighbour.
    CGPoint p = CGPointMake(
        MIN(_aim.origin.x + MIN(MAX(x, 0), 1) * _aim.size.width, CGRectGetMaxX(_aim) - 0.5),
        MIN(_aim.origin.y + MIN(MAX(y, 0), 1) * _aim.size.height, CGRectGetMaxY(_aim) - 0.5));
    // Only what a keyboard can say: the named keys, and which side they are on.
    CGEventFlags keys = flags & (0xFFFFull | kCGEventFlagMaskAlphaShift | kCGEventFlagMaskShift | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate |
        kCGEventFlagMaskCommand | kCGEventFlagMaskHelp | kCGEventFlagMaskSecondaryFn | kCGEventFlagMaskNumericPad);
    switch (kind) {
        case OTTO_IN_MOVE: {
            int32_t held = -1;
            for (int32_t i = 0; i < 32 && held < 0; i++) if (_buttons[i]) held = i;
            if (held >= 0 && _allowed && now_ns() - _ownedAt > 30 * Millisecond) {
                _ownedAt = now_ns();
                if ([self owns:p]) _owned = p;
                else if (self.dragging) {
                    [self letButtonsGo];
                    return;
                }
            }
            [self mouse:held < 0 ? kCGEventMouseMoved : held == 0 ? kCGEventLeftMouseDragged : held == 1 ? kCGEventRightMouseDragged : kCGEventOtherMouseDragged
                at:p button:MAX(held, 0) clicks:0 flags:keys];
            break;
        }
        case OTTO_IN_DOWN:
            if (a < 0 || a > 31 || ![self reach:p]) return;
            if (!self.holding) _drags = drag_count();
            _owned = p;
            _buttons[a] = true;
            if (a == 0) [self sentPassword];
            [self mouse:a == 0 ? kCGEventLeftMouseDown : a == 1 ? kCGEventRightMouseDown : kCGEventOtherMouseDown at:p button:a clicks:MIN(MAX(b, 1), 10) flags:keys];
            break;
        case OTTO_IN_UP:
            if (a < 0 || a > 31 || !_buttons[a]) return;
            if (_allowed && ![self owns:p]) {
                if (self.dragging) {
                    [self letButtonsGo];
                    return;
                }
                // Selecting or resizing. The app may just be starting a drag.
                p = _owned;
            }
            _buttons[a] = false;
            [self mouse:a == 0 ? kCGEventLeftMouseUp : a == 1 ? kCGEventRightMouseUp : kCGEventOtherMouseUp at:p button:a clicks:MIN(MAX(b, 1), 10) flags:keys];
            break;
        case OTTO_IN_SCROLL: {
            if (![self reach:p]) return;
            CGEventRef event = CGEventCreateScrollWheelEvent2(_source, kCGScrollEventUnitPixel, 2, a, b, 0);
            if (!event) return;
            CGEventSetLocation(event, p);
            if (c || d) {
                CGEventSetIntegerValueField(event, kCGScrollWheelEventIsContinuous, 1);
                CGEventSetIntegerValueField(event, kCGScrollWheelEventScrollPhase, c);
                CGEventSetIntegerValueField(event, kCGScrollWheelEventMomentumPhase, d);
            }
            [self post:event flags:keys toApp:NO];
            break;
        }
        case OTTO_IN_KEY:
            if (a < 0 || a > 255) return;
            if (b) {
                if (d) { // Lock Screen. Not for a viewer of only some apps.
                    if (!c && !_allowed) lock_mac();
                    return;
                }
                if (![self reachKeys]) return;
                if (!c && (a == 36 || a == 76)) [self sentPassword];
                _keys[a] = true;
            } else if (!_keys[a]) return;
            else _keys[a] = false;
            [self key:a down:b != 0 again:c != 0 flags:keys];
            break;
        case OTTO_IN_FLAGS:
            // Caps Lock is a state, not a key that is held: each key brings it.
            if (a < 0 || a > 255 || a == 57 || _keys[a] == (b != 0)) return;
            _keys[a] = b != 0;
            [self key:a down:b != 0 again:NO flags:keys];
            break;
    }
}
- (BOOL)holding {
    for (int32_t i = 0; i < 32; i++) if (_buttons[i]) return YES;
    return NO;
}
// Something is being dragged that could be dropped into another app. Selecting
// text or resizing a window is not: that stays with the app it began in.
- (BOOL)dragging { return drag_count() != _drags; }
// With a list of allowed apps nothing is dropped outside the shown one: Escape
// cancels the drag, and the button is let go of inside.
- (void)letButtonsGo {
    if (!self.holding) return;
    CGPoint p = _allowed ? _owned : _at;
    if (_allowed && self.dragging) {
        for (int down = 1; down >= 0; down--) {
            CGEventRef escape = CGEventCreateKeyboardEvent(_source, 53, down != 0);
            if (escape) [self post:escape flags:0 toApp:NO];
        }
    }
    for (int32_t i = 0; i < 32; i++) {
        if (!_buttons[i]) continue;
        _buttons[i] = false;
        [self mouse:i == 0 ? kCGEventLeftMouseUp : i == 1 ? kCGEventRightMouseUp : kCGEventOtherMouseUp at:p button:i clicks:1 flags:0];
    }
}
- (void)letGo {
    [self letButtonsGo];
    for (int32_t i = 0; i < 256; i++) {
        if (!_keys[i]) continue;
        _keys[i] = false;
        [self key:i down:NO again:NO flags:0];
    }
}
// With a list of allowed apps a key goes to the app itself, past Spotlight, the
// app switcher and every other shortcut that would lead out of it.
- (void)post:(CGEventRef)event flags:(CGEventFlags)flags toApp:(BOOL)toApp {
    CGEventSetFlags(event, flags);
    if (!toApp) CGEventPost(kCGHIDEventTap, event);
    else if (_aimApp > 0) CGEventPostToPid(_aimApp, event);
    CFRelease(event);
}
- (void)mouse:(CGEventType)type at:(CGPoint)p button:(int32_t)button clicks:(int32_t)clicks flags:(CGEventFlags)flags {
    CGEventRef event = CGEventCreateMouseEvent(_source, type, p, (CGMouseButton)button);
    if (!event) return;
    CGEventSetIntegerValueField(event, kCGMouseEventDeltaX, (int64_t)(p.x - _at.x));
    CGEventSetIntegerValueField(event, kCGMouseEventDeltaY, (int64_t)(p.y - _at.y));
    if (clicks > 0) CGEventSetIntegerValueField(event, kCGMouseEventClickState, clicks);
    _at = p;
    [self post:event flags:flags toApp:NO];
}
- (void)key:(int32_t)code down:(BOOL)down again:(BOOL)again flags:(CGEventFlags)flags {
    CGEventRef event = CGEventCreateKeyboardEvent(_source, (CGKeyCode)code, down);
    if (!event) return;
    if (again) CGEventSetIntegerValueField(event, kCGKeyboardEventAutorepeat, 1);
    [self post:event flags:flags toApp:_allowed != nil];
}

// While an app is shown, a click or a key must not reach another one.
- (BOOL)reach:(CGPoint)p {
    if (!_aimPids) return YES;
    uint64_t now = now_ns();
    if (now < _okUntil && fabs(p.x - _okAt.x) < 4 && fabs(p.y - _okAt.y) < 4) return YES;
    if (![self owns:p]) {
        if (![self forward]) return NO;
        BOOL owns = NO;
        for (int i = 0; i < 8 && !owns && !atomic_load(&_closed); i++) {
            usleep(25000);
            owns = [self owns:p];
        }
        if (!owns) return NO;
    }
    _okUntil = now_ns() + 100 * Millisecond; // a scroll asks 120 times a second
    _okAt = p;
    return YES;
}
- (BOOL)reachKeys {
    if (!_aimPids || [_aimPids containsObject:@(atomic_load(&_front))]) return YES;
    if (![self forward]) return NO;
    for (int i = 0; i < 8 && !atomic_load(&_closed); i++) {
        usleep(25000);
        if ([_aimPids containsObject:@(atomic_load(&_front))]) return YES;
    }
    return NO;
}
- (BOOL)forward {
    uint64_t now = now_ns();
    if (_aimApp <= 0 || now - _forwardAt < Second) return NO;
    _forwardAt = now;
    bring_forward(_aimApp, NO);
    return YES;
}
- (BOOL)owns:(CGPoint)p {
    BOOL holding = self.holding;
    for (NSDictionary *window in windows_now(NO)) {
        CGRect frame = window_frame(window);
        if (CGRectIsNull(frame) || !CGRectContainsPoint(frame, p) || !window_seen(window)) continue;
        // The picture of what is dragged is under the pointer everywhere.
        if (holding && [window[(__bridge id)kCGWindowLayer] intValue] == CGWindowLevelForKey(kCGDraggingWindowLevelKey)) continue;
        pid_t pid = window_owner(window);
        if ([_aimPids containsObject:@(pid)]) return YES;
        // The Dock has a clear window over its whole display. What is really
        // under the pointer there, only accessibility can say.
        CGDirectDisplayID display = 0;
        uint32_t count = 0;
        NSString *owner = [NSRunningApplication runningApplicationWithProcessIdentifier:pid].bundleIdentifier;
        if (![owner isEqual:@"com.apple.dock"] || CGGetDisplaysWithPoint(p, 1, &display, &count) != kCGErrorSuccess || !count ||
            !CGRectContainsRect(frame, CGDisplayBounds(display))) return NO;
        pid_t hit = [self under:p];
        if (hit == pid || (hit <= 0 && _allowed)) return NO;
    }
    return NO;
}
- (pid_t)under:(CGPoint)p {
    AXUIElementRef everything = AXUIElementCreateSystemWide(), element = NULL;
    if (!everything) return -1;
    AXUIElementSetMessagingTimeout(everything, 0.25);
    pid_t pid = -1;
    if (AXUIElementCopyElementAtPosition(everything, (float)p.x, (float)p.y, &element) == kAXErrorSuccess && element) {
        if (AXUIElementGetPid(element, &pid) != kAXErrorSuccess) pid = -1;
        CFRelease(element);
    }
    CFRelease(everything);
    return pid;
}
@end

#pragma mark - Called from Rust, on any thread

void otto_host_open(uint64_t session, const char *apps) {
    if (@available(macOS 14.0, *)) @autoreleasepool { guarded(^{
        // A list that cannot be read allows nothing, never everything.
        NSMutableArray<NSString *> *only = nil;
        if (apps) {
            only = [NSMutableArray new];
            NSData *data = [NSData dataWithBytes:apps length:strlen(apps)];
            id list = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
            if ([list isKindOfClass:NSArray.class]) for (id one in list) if ([one isKindOfClass:NSString.class]) [only addObject:one];
        }
        OttoHost *host = [[OttoHost alloc] initWithSession:session apps:only];
        os_unfair_lock_lock(&gate);
        OttoHost *before = current;
        current = host;
        os_unfair_lock_unlock(&gate);
        [before close:0];
        // After it is current: see watch_unlock.
        if (atomic_exchange(&owedLock, 0) && !screen_locked()) [host takeOverLock];
        [host open];
    }); }
}
void otto_host_show(uint64_t session, const char *target, int32_t max_side) {
    if (@available(macOS 14.0, *)) @autoreleasepool {
        NSString *text = target ? @(target) : nil;
        [host_of(session) show:text ?: @"" side:max_side];
    }
}
void otto_host_key(uint64_t session) {
    if (@available(macOS 14.0, *)) @autoreleasepool { [host_of(session) wantKey]; }
}
void otto_host_bitrate(uint64_t session, int32_t bits_per_second) {
    if (@available(macOS 14.0, *)) @autoreleasepool { [host_of(session) bitrate:bits_per_second]; }
}
void otto_host_behind(uint64_t session, bool behind) {
    if (@available(macOS 14.0, *)) @autoreleasepool { [host_of(session) behind:behind]; }
}
void otto_host_input(uint64_t session, uint32_t input, uint32_t kind, float x, float y,
                     int32_t a, int32_t b, int32_t c, int32_t d, uint64_t flags) {
    if (@available(macOS 14.0, *)) @autoreleasepool {
        [host_of(session) input:input kind:kind x:x y:y a:a b:b c:c d:d flags:flags];
    }
}
void otto_host_release(uint64_t session) {
    if (@available(macOS 14.0, *)) @autoreleasepool { [host_of(session) letGoSoon]; }
}
void otto_host_clipboard(uint64_t session, bool on, const char *text) {
    if (@available(macOS 14.0, *)) @autoreleasepool { [host_of(session) clipboard:on text:text ? @(text) : nil]; }
}
void otto_host_close(uint64_t session, int32_t relock) {
    if (@available(macOS 14.0, *)) @autoreleasepool {
        os_unfair_lock_lock(&gate);
        OttoHost *host = current.session == session ? current : nil;
        if (host) current = nil;
        os_unfair_lock_unlock(&gate);
        guarded(^{
            if (host) [host close:relock];
            else if (relock == 1 && atomic_exchange(&owedLock, 0)) lock_mac(); // Otto quits
        });
    }
}

void otto_host_quit(void) {
    @autoreleasepool { guarded(^{
        uint64_t start = now_ns(), until = atomic_load(&unlockUntil);
        BOOL unlocking = until > start;
        uint64_t asked = atomic_load(&lockAsked);
        BOOL owed = atomic_exchange(&owedLock, 0) != 0;
        if (!owed && !unlocking && (!asked || start > asked + 3 * Second)) return;
        uint64_t sent = 0;
        BOOL pressed = NO;
        while (now_ns() - start < 500 * Millisecond) {
            if (screen_locked()) {
                // The typed password may still open it.
                if (!unlocking || sent) return;
            } else if (!sent) {
                lock_now();
                sent = now_ns();
            } else if (!pressed && now_ns() - sent > 200 * Millisecond) {
                press_lock();
                pressed = YES;
            }
            usleep(20000);
        }
    }); }
}

char *otto_host_permissions(void) {
    @autoreleasepool {
        __block NSString *text = nil;
        guarded(^{
            BOOL moved = NO, supported = NO;
            if (@available(macOS 27.3, *)) moved = YES;
            if (@available(macOS 14.0, *)) supported = can_encode();
            text = json(@{
                @"capture": @((BOOL)CGPreflightScreenCaptureAccess()), @"control": @(control_allowed(NO)),
                @"control_place": moved ? @"override" : @"accessibility",
                @"screens": @(displays_now(nil).count), @"stays_awake": @(stays_awake()), @"locked": @(screen_locked()), @"supported": @(supported),
            });
        });
        return strdup(text.UTF8String ?: "{}");
    }
}

void otto_host_ask(int32_t what) {
    // Both macOS calls can wait for its privacy service.
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ @autoreleasepool { guarded(^{
        // macOS shows its own question only once, or on 27.3 maybe not at all.
        // Asking also puts Otto in the list, so the page is opened as well.
        if (what == 0) {
            if (!CGRequestScreenCaptureAccess()) open_privacy(@"Privacy_ScreenCapture");
        } else if (what == 1) {
            // Also the address of "System & App Protection Override" on 27.3.
            if (!control_allowed(YES)) open_privacy(@"Privacy_Accessibility");
        }
    }); } });
}

void otto_host_confirm(uint64_t id, const char *reason) {
    NSString *why = reason ? @(reason) : nil;
    dispatch_async(dispatch_get_main_queue(), ^{ guarded(^{
        LAContext *context = [LAContext new];
        NSError *problem = nil;
        if (![context canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:&problem]) {
            otto_host_confirmed(id, false, problem.code == LAErrorPasscodeNotSet
                ? "This Mac has no password. Set one in System Settings, then try again."
                : "macOS could not ask for Touch ID or the password. Try again.");
            return;
        }
        // An empty reason raises. The context lives until it has answered.
        [context evaluatePolicy:LAPolicyDeviceOwnerAuthentication localizedReason:why.length ? why : @"change who can control this Mac"
            reply:^(BOOL ok, NSError *error) {
                (void)context;
                BOOL cancelled = error.code == LAErrorUserCancel || error.code == LAErrorSystemCancel || error.code == LAErrorAppCancel;
                otto_host_confirmed(id, ok, ok ? NULL : cancelled ? "Nothing was changed: it was not confirmed." : "macOS did not accept that. Try again.");
            }];
    }); });
}
