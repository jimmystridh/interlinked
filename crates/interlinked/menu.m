#import <AppKit/AppKit.h>

extern void interlinked_start_updates(NSMenu *);
extern void interlinked_menu_event(uint64_t);

static NSImage *menuIcon(void) {
    NSImage *image =
        [NSImage imageWithSize:NSMakeSize(18, 18)
                       flipped:YES
                drawingHandler:^BOOL(__unused NSRect rect) {
                  NSAffineTransform *transform = [NSAffineTransform transform];
                  [transform translateXBy:0.75 yBy:0.25];
                  [transform scaleBy:0.125];
                  [transform concat];
                  NSPoint outer[] = {{0, 0},    {132, 0},   {132, 36}, {120, 36}, {120, 12},  {12, 12},
                                     {12, 128}, {120, 128}, {120, 74}, {132, 74}, {132, 140}, {0, 140}};
                  NSPoint middle[] = {{24, 24}, {108, 24}, {108, 60},  {96, 60},   {96, 36},
                                      {36, 36}, {36, 104}, {108, 104}, {108, 116}, {24, 116}};
                  NSPoint inner[] = {{48, 48}, {84, 48}, {84, 60},  {60, 60},  {60, 80},
                                     {96, 80}, {96, 72}, {108, 72}, {108, 92}, {48, 92}};
                  [NSColor.blackColor setFill];
                  NSBezierPath *path = [NSBezierPath bezierPath];
                  [path appendBezierPathWithPoints:outer count:12];
                  [path closePath];
                  [path fill];
                  path = [NSBezierPath bezierPath];
                  [path appendBezierPathWithPoints:middle count:10];
                  [path closePath];
                  [path fill];
                  path = [NSBezierPath bezierPath];
                  [path appendBezierPathWithPoints:inner count:10];
                  [path closePath];
                  [path fill];
                  return YES;
                }];
    image.template = YES;
    return image;
}

@interface InterlinkedMenu : NSObject
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic) BOOL agent;
@property(nonatomic) NSInteger command;
@end

static InterlinkedMenu *owner;

@implementation InterlinkedMenu
- (void)selectItem:(NSMenuItem *)sender {
    if (sender.tag == 3) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"Quit Interlinked completely?";
        alert.informativeText = @"Phones will disconnect and the background service will be turned off, "
                                @"including at login. Turn it back on in Activity.";
        [alert addButtonWithTitle:@"Cancel"];
        [alert addButtonWithTitle:@"Quit Completely"];
        if ([alert runModal] != NSAlertSecondButtonReturn)
            return;
    }
    if (!self.agent) {
        interlinked_menu_event(sender.tag);
    } else if (sender.tag == 1) {
        NSWorkspaceOpenConfiguration *config = [NSWorkspaceOpenConfiguration configuration];
        config.createsNewApplicationInstance = YES;
        [NSWorkspace.sharedWorkspace
            openApplicationAtURL:NSBundle.mainBundle.bundleURL
                   configuration:config
               completionHandler:^(__unused NSRunningApplication *app, NSError *error) {
                 if (error)
                     NSLog(@"Cannot open Interlinked: %@", error);
               }];
    } else {
        self.command = sender.tag;
    }
}
- (NSMenuItem *)row:(NSString *)title action:(NSInteger)tag {
    NSMenuItem *row = [self.item.menu addItemWithTitle:title
                                                action:tag ? @selector(selectItem:) : NULL
                                         keyEquivalent:@""];
    row.target = self;
    row.tag = tag;
    row.enabled = tag != 0;
    return row;
}
@end

void interlinked_menu(bool agent, bool enabled, bool busy, bool paused, size_t running, size_t approvals,
                      size_t phones) {
    if (!NSThread.isMainThread || !NSApp)
        return;
    if (!owner) {
        owner = [InterlinkedMenu new];
        owner.agent = agent;
        owner.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
        owner.item.button.image = menuIcon();
        owner.item.button.toolTip = @"Interlinked";
        [owner.item.button setAccessibilityLabel:@"Interlinked"];
        owner.item.menu = [NSMenu new];
        owner.item.menu.autoenablesItems = NO;
        [owner row:@"Interlinked" action:0];
        for (NSString *symbol in @[ @"play.circle", @"checkmark.bubble", @"iphone" ]) {
            [owner row:@"" action:0].image = [NSImage imageWithSystemSymbolName:symbol
                                                       accessibilityDescription:nil];
        }
        [owner.item.menu addItem:NSMenuItem.separatorItem];
        [owner row:@"Open Interlinked" action:1];
        [owner row:@"" action:2];
        [owner.item.menu addItem:NSMenuItem.separatorItem];
        [owner row:@"Quit Completely…" action:3];
        if (!agent) interlinked_start_updates(owner.item.menu);
    }
    NSArray<NSMenuItem *> *rows = owner.item.menu.itemArray;
    rows[0].title = busy      ? @"Updating background service…"
                    : paused  ? @"Background service paused"
                    : agent   ? @"Background service running"
                    : enabled ? @"Background service on"
                              : @"Background service off";
    rows[1].title = [NSString stringWithFormat:@"Running Sessions    %zu", running];
    rows[2].title = [NSString stringWithFormat:@"Pending approvals    %zu", approvals];
    rows[3].title = [NSString stringWithFormat:@"Connected phones    %zu", phones];
    rows[6].title = agent ? (paused ? @"Resume Background Service" : @"Pause Background Service")
                          : (enabled ? @"Turn Off Background Service" : @"Turn On Background Service");
    rows[6].enabled = !busy && (!agent || (!running && !approvals));
    rows[8].enabled = !busy && !running && !approvals;
}

// Keep serving phone requests even during AppKit menu tracking.
void interlinked_agent_loop(void *context, bool (*tick)(void *, NSInteger)) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        __block BOOL ticking = NO;
        NSTimer *timer = [NSTimer
            timerWithTimeInterval:0.1
                          repeats:YES
                            block:^(NSTimer *timer) {
                              if (ticking)
                                  return;
                              ticking = YES;
                              NSInteger command = owner.command;
                              owner.command = 0;
                              if (!tick(context, command)) {
                                  [timer invalidate];
                                  [owner.item.menu cancelTracking];
                                  if (NSApp.modalWindow)
                                      [NSApp abortModal];
                                  [NSApp stop:nil];
                                  [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                                                      location:NSZeroPoint
                                                                 modifierFlags:0
                                                                     timestamp:0
                                                                  windowNumber:0
                                                                       context:nil
                                                                       subtype:0
                                                                         data1:0
                                                                         data2:0]
                                           atStart:NO];
                              }
                              ticking = NO;
                            }];
        [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
        [NSApp run];
        [timer invalidate];
        if (owner)
            [NSStatusBar.systemStatusBar removeStatusItem:owner.item];
        owner = nil;
    }
}
