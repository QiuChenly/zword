// Self-built AppKit startup fixture using direct Objective-C class references.
// Static analysis only; never run.
//
// This is the plain Objective-C shape: the class reference slot is loaded
// directly, alloc+init may be fused into objc_alloc_init, and the autorelease
// pool and ARC release calls wrap the same sharedApplication -> setDelegate: ->
// run sequence. It has no Swift globals or metadata accessors.
#import <AppKit/AppKit.h>

@interface FixtureDelegate : NSObject <NSApplicationDelegate>
@end

@implementation FixtureDelegate
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
}
@end

// Negative control: an ordinary C function must stay on the generic path.
__attribute__((noinline))
long fixture_plain_add(long a, long b) {
    return a + b;
}

int main(int argc, const char *argv[]) {
    (void)argc;
    (void)argv;
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        FixtureDelegate *delegate = [[FixtureDelegate alloc] init];
        [app setDelegate:delegate];
        [app run];
    }
    return 0;
}
