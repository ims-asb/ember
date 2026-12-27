// One plain window at x y w h (from the top left of the first screen), for this test only.
#import <Cocoa/Cocoa.h>
int main(int argc, char **argv) {
  @autoreleasepool {
    NSApplication *app = [NSApplication sharedApplication];
    app.activationPolicy = NSApplicationActivationPolicyRegular;
    double x = atof(argv[1]), y = atof(argv[2]), w = atof(argv[3]), h = atof(argv[4]);
    double top = NSScreen.screens[0].frame.size.height;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(x, top - y - h, w, h)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    [win setFrame:NSMakeRect(x, top - y - h, w, h) display:YES];
    [win makeKeyAndOrderFront:nil];
    [app activateIgnoringOtherApps:YES];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      NSRect f = win.frame;
      NSString *s = [NSString stringWithFormat:@"%.0f %.0f %.0f %.0f", f.origin.x, top - f.origin.y - f.size.height, f.size.width, f.size.height];
      [s writeToFile:[NSString stringWithUTF8String:argv[5]] atomically:YES encoding:NSUTF8StringEncoding error:nil];
    });
    [app run];
  }
}
