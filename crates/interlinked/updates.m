#import <AppKit/AppKit.h>

extern void interlinked_local_update(const char *repository, const char *approved);

// Distribution bundles embed Sparkle. Development builds have no framework dependency.
@protocol InterlinkedSparkleController <NSObject>
- (instancetype)initWithUpdaterDelegate:(id)delegate userDriverDelegate:(id)driver;
- (void)checkForUpdates:(id)sender;
@end

@interface InterlinkedUpdates : NSObject
@property(copy) NSString *repository;
@property(strong) id<InterlinkedSparkleController> sparkle;
@property(strong) NSMenuItem *appItem;
@property(strong) NSMenuItem *statusItem;
@property BOOL hosted;
@property BOOL busy;
@property BOOL automatic;
@property BOOL installing;
@end

static InterlinkedUpdates *updates;

@implementation InterlinkedUpdates
- (void)setProgress:(NSString *)title {
    self.busy = title != nil;
    for (NSMenuItem *item in @[self.appItem, self.statusItem]) {
        item.title = title ?: @"Check for Updates…";
        item.enabled = !self.busy;
    }
}

- (BOOL)validateMenuItem:(NSMenuItem *)item {
    return !self.busy;
}

- (void)check:(id)sender {
    if (self.busy) return;
    if (self.sparkle) {
        [self.sparkle checkForUpdates:sender];
        return;
    }
    if (self.hosted) {
        NSAlert *error = [NSAlert new];
        error.messageText = @"Could not load the update framework";
        error.informativeText = @"Reinstall the signed Interlinked release and try again.";
        [error runModal];
        return;
    }
    if (!self.repository.length) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"No update source configured";
        alert.informativeText = @"Choose a trusted local Interlinked checkout to check its main branch. Builds run only after you approve an update.";
        [alert addButtonWithTitle:@"Choose Repository…"];
        [alert addButtonWithTitle:@"Cancel"];
        if ([alert runModal] != NSAlertFirstButtonReturn) return;
        NSOpenPanel *panel = [NSOpenPanel openPanel];
        panel.canChooseDirectories = YES;
        panel.canChooseFiles = NO;
        if ([panel runModal] != NSModalResponseOK) return;
        self.repository = panel.URL.path;
        [NSUserDefaults.standardUserDefaults setObject:self.repository forKey:@"InterlinkedUpdateRepository"];
    }
    self.automatic = sender == nil;
    self.installing = NO;
    [self setProgress:@"Checking for Updates…"];
    interlinked_local_update(self.repository.UTF8String, "");
}

- (void)scheduledCheck {
    NSUserDefaults *prefs = NSUserDefaults.standardUserDefaults;
    if (!self.repository.length || self.busy || !NSApp.active || NSApp.modalWindow ||
        [prefs boolForKey:@"InterlinkedDisableUpdateChecks"]) return;
    NSTimeInterval now = NSDate.date.timeIntervalSince1970;
    NSTimeInterval last = [prefs doubleForKey:@"InterlinkedLastUpdateCheck"];
    if (last <= now && now - last < 6 * 3600) return;
    [prefs setDouble:now forKey:@"InterlinkedLastUpdateCheck"];
    [self check:nil];
}

- (void)finish:(NSString *)revision message:(NSString *)message failed:(BOOL)failed {
    BOOL installing = self.installing;
    [self setProgress:nil];
    NSUserDefaults *prefs = NSUserDefaults.standardUserDefaults;
    if (self.automatic && !installing) {
        if (failed) NSLog(@"Interlinked update check: %@", message);
        if (!revision.length || !NSApp.active || NSApp.modalWindow ||
            [revision isEqualToString:[prefs stringForKey:@"InterlinkedSkippedRevision"]]) return;
    }
    NSAlert *alert = [NSAlert new];
    alert.messageText = failed ? @"Update failed" : revision.length ? @"An Interlinked update is available" : @"Interlinked Updates";
    alert.informativeText = message;
    if (!revision.length) {
        [alert addButtonWithTitle:@"OK"];
        [alert runModal];
        return;
    }
    [alert addButtonWithTitle:@"Build and Install on Quit"].keyEquivalent = @"";
    [alert addButtonWithTitle:@"Remind Me Later"].keyEquivalent = @"\e";
    [alert addButtonWithTitle:@"Skip This Version"];
    [self setProgress:@"Review Update…"];
    void (^respond)(NSModalResponse) = ^(NSModalResponse choice) {
        [self setProgress:nil];
        [prefs setDouble:NSDate.date.timeIntervalSince1970 forKey:@"InterlinkedLastUpdateCheck"];
        if (choice == NSAlertThirdButtonReturn)
            [prefs setObject:revision forKey:@"InterlinkedSkippedRevision"];
        if (choice != NSAlertFirstButtonReturn) return;
        self.installing = YES;
        [self setProgress:@"Building Update…"];
        interlinked_local_update(self.repository.UTF8String, revision.UTF8String);
    };
    if (NSApp.mainWindow) {
        [alert beginSheetModalForWindow:NSApp.mainWindow completionHandler:respond];
    } else {
        respond([alert runModal]);
    }
}
@end

void interlinked_update_result(const char *revision, const char *message, bool failed) {
    @autoreleasepool {
        NSString *sha = [NSString stringWithUTF8String:revision];
        NSString *text = [NSString stringWithUTF8String:message];
        dispatch_async(dispatch_get_main_queue(), ^{ [updates finish:sha message:text failed:failed]; });
    }
}

void interlinked_start_updates(NSMenu *statusMenu) {
    NSBundle *bundle = NSBundle.mainBundle;
    if (updates || ![bundle.bundleIdentifier isEqualToString:@"dev.interlinked.desktop"]) return;
    updates = [InterlinkedUpdates new];
    updates.repository = [NSUserDefaults.standardUserDefaults stringForKey:@"InterlinkedUpdateRepository"];
    if (!updates.repository.length && [bundle objectForInfoDictionaryKey:@"SUFeedURL"]) {
        updates.hosted = YES;
        NSBundle *framework = [NSBundle bundleWithPath:[bundle.privateFrameworksPath stringByAppendingPathComponent:@"Sparkle.framework"]];
        Class controller = [framework classNamed:@"SPUStandardUpdaterController"];
        updates.sparkle = [(id<InterlinkedSparkleController>)[controller alloc] initWithUpdaterDelegate:nil userDriverDelegate:nil];
    }
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:@"Check for Updates…" action:@selector(check:) keyEquivalent:@""];
    item.target = updates;
    updates.appItem = item;
    updates.statusItem = [item copy];
    updates.statusItem.target = updates;
    NSMenu *appMenu = NSApp.mainMenu.itemArray.firstObject.submenu;
    [appMenu insertItem:item atIndex:MIN(1, appMenu.numberOfItems)];
    [statusMenu addItem:NSMenuItem.separatorItem];
    [statusMenu addItem:updates.statusItem];
    if (!updates.hosted) {
        [NSTimer scheduledTimerWithTimeInterval:60 repeats:YES block:^(__unused NSTimer *timer) {
            [updates scheduledCheck];
        }];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 8 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
            [updates scheduledCheck];
        });
    }
}
