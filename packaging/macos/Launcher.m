// The console, pairing, credentials and network policy belong to the CLI.
// This window supplies only the user's viewer addresses and app resource paths.
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#include <arpa/inet.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

static NSString *corePath(void) {
    return [NSBundle.mainBundle.executablePath.stringByDeletingLastPathComponent
        stringByAppendingPathComponent:@"vibeshine-core"];
}

@interface HostWindow : NSObject <NSApplicationDelegate>
@property(strong) NSWindow *window;
@property(strong) NSTextField *viewers, *status;
@property(strong) NSButton *toggle, *access, *console;
@property(strong) NSURL *consoleURL;
@property(strong) NSTask *host;
@property BOOL quitting;
@end

@implementation HostWindow
- (void)applicationDidFinishLaunching:(NSNotification *)notice {
    NSMenu *bar = [NSMenu new];
    NSMenu *app = [[NSMenu alloc] initWithTitle:@"Amaterasu"];
    [app addItemWithTitle:@"Quit Amaterasu" action:@selector(terminate:) keyEquivalent:@"q"];
    [bar addItemWithTitle:@"Amaterasu" action:NULL keyEquivalent:@""].submenu = app;
    NSMenu *edit = [[NSMenu alloc] initWithTitle:@"Edit"];
    [edit addItemWithTitle:@"Cut" action:@selector(cut:) keyEquivalent:@"x"];
    [edit addItemWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@"c"];
    [edit addItemWithTitle:@"Paste" action:@selector(paste:) keyEquivalent:@"v"];
    [edit addItemWithTitle:@"Select All" action:@selector(selectAll:) keyEquivalent:@"a"];
    [bar addItemWithTitle:@"Edit" action:NULL keyEquivalent:@""].submenu = edit;
    NSApp.mainMenu = bar;

    self.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 520, 234)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    self.window.releasedWhenClosed = NO;
    self.window.title = @"Amaterasu";
    self.viewers = [NSTextField textFieldWithString:@""];
    self.viewers.placeholderString = @"Leave empty for this Mac only";
    self.status = [NSTextField wrappingLabelWithString:@"Start the host, then open the web console to pair a viewer."];
    self.access = [NSButton buttonWithTitle:@"Allow Screen Recording" target:self action:@selector(requestAccess:)];
    self.toggle = [NSButton buttonWithTitle:@"Start Host" target:self action:@selector(toggleHost:)];
    self.console = [NSButton buttonWithTitle:@"Open Console" target:self action:@selector(openConsole:)];
    self.console.enabled = NO;
    NSStackView *buttons = [NSStackView stackViewWithViews:@[self.toggle, self.console, self.access]];
    NSTextField *label = [NSTextField labelWithString:@"Allowed viewer IPv4 addresses"];
    label.font = [NSFont boldSystemFontOfSize:15];
    NSTextField *hint = [NSTextField labelWithString:@"Separate addresses with spaces. Pairing is required for streaming."];
    hint.textColor = NSColor.secondaryLabelColor;
    NSStackView *stack = [NSStackView stackViewWithViews:@[label, hint, self.viewers, buttons, self.status]];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 12;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    NSView *view = self.window.contentView;
    [view addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.topAnchor constraintEqualToAnchor:view.topAnchor constant:24],
        [stack.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:24],
        [stack.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-24],
        [self.viewers.widthAnchor constraintEqualToAnchor:stack.widthAnchor],
        [self.status.widthAnchor constraintEqualToAnchor:stack.widthAnchor]
    ]];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
    [self updateAccess];
}

- (void)updateAccess {
    BOOL enabled = CGPreflightScreenCaptureAccess();
    self.access.enabled = !enabled;
    self.access.title = enabled ? @"Recording Allowed" : @"Allow Screen Recording";
}

- (void)applicationDidBecomeActive:(NSNotification *)notice {
    [self updateAccess];
}

- (void)requestAccess:(id)sender {
    CGRequestScreenCaptureAccess();
    [self updateAccess];
}

- (void)openConsole:(id)sender {
    if (self.consoleURL && self.host.running)
        [NSWorkspace.sharedWorkspace openURL:self.consoleURL];
}

// The core may select another port at startup or after settings change.
// Accept only its explicit loopback readiness message. Never follow a URL
// supplied by a plugin or by a remote service.
- (void)readStatus:(NSFileHandle *)handle task:(NSTask *)task {
    FILE *stream = fdopen(dup(handle.fileDescriptor), "r");
    if (!stream) return;
    char line[4096];
    while (fgets(line, sizeof(line), stream)) {
        unsigned port;
        int end = 0;
        if (sscanf(line, "Web console https://127.0.0.1:%u/ | Moonlight HTTP %n", &port, &end) != 1
            || !end || !port || port > 65535) continue;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (task != self.host || !task.running) return;
            NSString *url = [NSString stringWithFormat:@"https://127.0.0.1:%u/", port];
            self.consoleURL = [NSURL URLWithString:url];
            self.console.enabled = YES;
            self.status.stringValue = [@"Host running. Web console at " stringByAppendingString:url];
        });
    }
    fclose(stream);
}

- (void)toggleHost:(id)sender {
    if (self.host) {
        self.toggle.enabled = self.console.enabled = NO;
        self.status.stringValue = @"Stopping the host…";
        if (self.host.running) [self.host terminate];
        return;
    }
    NSString *state = [NSHomeDirectory() stringByAppendingPathComponent:@"Library/Application Support/Amaterasu"];
    NSMutableArray *args = [NSMutableArray arrayWithObjects:@"serve",
        [state stringByAppendingPathComponent:@"host.sqlite"], @"--init-port", @"47989", nil];
    for (NSString *ip in [self.viewers.stringValue componentsSeparatedByCharactersInSet:
                           NSCharacterSet.whitespaceAndNewlineCharacterSet]) {
        if (!ip.length) continue;
        struct in_addr address;
        if (inet_pton(AF_INET, ip.UTF8String, &address) != 1) {
            self.status.stringValue = @"Use IPv4 addresses only, separated by spaces.";
            return;
        }
        [args addObject:ip];
    }
    NSError *error = nil;
    if (![NSFileManager.defaultManager createDirectoryAtPath:state withIntermediateDirectories:YES
        attributes:@{NSFilePosixPermissions:@0700} error:&error]) {
        self.status.stringValue = error.localizedDescription;
        return;
    }
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:corePath()];
    task.arguments = args;
    NSPipe *pipe = [NSPipe pipe];
    task.standardError = pipe;
    task.terminationHandler = ^(NSTask *finished) {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.host != finished) return;
            self.host = nil;
            self.consoleURL = nil;
            self.console.enabled = NO;
            self.toggle.title = @"Start Host";
            self.toggle.enabled = self.viewers.enabled = YES;
            self.status.stringValue = finished.terminationStatus == 0 ? @"Host stopped." :
                @"The host exited early. Run the bundled CLI in Terminal for details.";
            if (self.quitting) [NSApp replyToApplicationShouldTerminate:YES];
        });
    };
    if (![task launchAndReturnError:&error]) {
        self.status.stringValue = error.localizedDescription;
        return;
    }
    self.host = task;
    self.viewers.enabled = NO;
    self.toggle.title = @"Stop Host";
    self.status.stringValue = @"Starting the host…";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        [self readStatus:pipe.fileHandleForReading task:task];
    });
}

- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app { return YES; }
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)app {
    if (!self.host.running) return NSTerminateNow;
    self.quitting = YES;
    [self.host terminate];
    return NSTerminateLater;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        umask(0077);
        NSString *web = [NSBundle.mainBundle.resourcePath stringByAppendingPathComponent:@"web"];
        if (!web || setenv("VIBESHINE_WEB_DIR", web.fileSystemRepresentation, 1) != 0) return 1;
        if (argc > 1) {
            NSString *path = corePath();
            if (!path) return 1;
            argv[0] = (char *)path.fileSystemRepresentation;
            execv(argv[0], argv);
            perror("Could not launch vibeshine-core");
            return 1;
        }
        NSApplication *app = NSApplication.sharedApplication;
        __attribute__((objc_precise_lifetime)) HostWindow *window = [HostWindow new];
        app.delegate = window;
        [app run];
        return 0;
    }
}
