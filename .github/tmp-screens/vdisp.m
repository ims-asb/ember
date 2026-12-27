// A second (virtual) screen for this test only. Arguments: left|right|above. Runs until killed.
#import <Cocoa/Cocoa.h>
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain) dispatch_queue_t queue;
@property(retain) NSString *name;
@property unsigned int maxPixelsWide, maxPixelsHigh, productID, vendorID, serialNum;
@property CGSize sizeInMillimeters;
@end
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)w height:(unsigned int)h refreshRate:(double)r;
@end
@interface CGVirtualDisplaySettings : NSObject
@property unsigned int hiDPI;
@property(retain) NSArray *modes;
@end
@interface CGVirtualDisplay : NSObject
@property(readonly) CGDirectDisplayID displayID;
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)s;
@end

int main(int argc, char **argv) {
  @autoreleasepool {
    CGVirtualDisplayDescriptor *d = [CGVirtualDisplayDescriptor new];
    d.queue = dispatch_get_global_queue(0, 0);
    d.name = @"Test screen";
    d.maxPixelsWide = 1920; d.maxPixelsHigh = 1080;
    d.sizeInMillimeters = CGSizeMake(600, 340);
    d.productID = 1; d.vendorID = 2; d.serialNum = 3;
    CGVirtualDisplay *screen = [[CGVirtualDisplay alloc] initWithDescriptor:d];
    CGVirtualDisplaySettings *s = [CGVirtualDisplaySettings new];
    s.modes = @[ [[CGVirtualDisplayMode alloc] initWithWidth:1280 height:720 refreshRate:60] ];
    if (!screen || ![screen applySettings:s]) { printf("no virtual screen\n"); return 1; }
    sleep(3);
    CGRect main = CGDisplayBounds(CGMainDisplayID());
    int x = (int)main.size.width, y = 0;
    if (!strcmp(argv[1], "left")) x = -1280;
    if (!strcmp(argv[1], "above")) { x = 0; y = -720; }
    CGDisplayConfigRef c;
    CGBeginDisplayConfiguration(&c);
    CGConfigureDisplayMirrorOfDisplay(c, screen.displayID, kCGNullDirectDisplay);
    CGConfigureDisplayOrigin(c, screen.displayID, x, y);
    CGCompleteDisplayConfiguration(c, kCGConfigureForSession);
    sleep(2);
    CGRect b = CGDisplayBounds(screen.displayID);
    printf("main %.0fx%.0f, second at %.0f,%.0f %.0fx%.0f\n", main.size.width, main.size.height,
           b.origin.x, b.origin.y, b.size.width, b.size.height);
    fflush(stdout);
    [[NSRunLoop currentRunLoop] run];
  }
}
