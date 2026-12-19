// Save sheets belong to the initiating Otto window. The selected filesystem
// path stays native. JS receives only a transfer ticket or a cancellation.
#import <AppKit/AppKit.h>

extern void otto_export_choice(void *context, const char *path, bool cancelled);

void otto_choose_export(void *ptr, const char *suggestion, void *context) {
    NSWindow *window = (__bridge NSWindow *)ptr;
    __block void *pending = context;
    void (^finish)(const char *, bool) = ^(const char *path, bool cancelled) {
        if (!pending) return;
        void *ctx = pending;
        pending = NULL;
        otto_export_choice(ctx, path, cancelled);
    };
    @try {
        if (!window.visible || window.attachedSheet) {
            finish(NULL, false);
            return;
        }
        NSSavePanel *panel = [NSSavePanel savePanel];
        panel.nameFieldStringValue = @(suggestion);
        panel.canCreateDirectories = YES;
        panel.extensionHidden = NO;
        panel.canSelectHiddenExtension = NO;
        panel.message = @"Choose where to save this export from Otto.";
        [panel beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
            if (result != NSModalResponseOK) {
                finish(NULL, true);
                return;
            }
            NSURL *url = panel.URL;
            finish(url.isFileURL ? url.fileSystemRepresentation : NULL, false);
        }];
    } @catch (NSException *exception) {
        finish(NULL, false);
    }
}
