#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

extern void interlinked_browser_event(uint64_t, const char *, NSString *);

@interface QuickPanel : NSPanel
@end
@implementation QuickPanel
- (BOOL)canBecomeKeyWindow {
    return YES;
}
- (BOOL)canBecomeMainWindow {
    return NO;
}
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    // The main window's Rune menu targets its own editor.
    if ([self.firstResponder isKindOfClass:NSTextView.class] &&
        (event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask) == NSEventModifierFlagCommand) {
        NSTextView *view = (NSTextView *)self.firstResponder;
        NSString *key = event.charactersIgnoringModifiers.lowercaseString;
        if ([key isEqual:@"v"])
            [view pasteAsPlainText:nil];
        else if ([key isEqual:@"a"])
            [view selectAll:nil];
        else if ([key isEqual:@"x"])
            [view cut:nil];
        else if ([key isEqual:@"c"])
            [view copy:nil];
        else if ([key isEqual:@"z"])
            [view.undoManager undo];
        else
            return [super performKeyEquivalent:event];
        return YES;
    }
    return [super performKeyEquivalent:event];
}
@end

@interface QuickPrompt : NSObject <NSTextViewDelegate>
@property QuickPanel *panel;
@property NSTextView *input;
@property NSPopUpButton *model, *effort, *project;
@property NSTextField *hint;
@property BOOL ideas;
@property NSButton *send;
@property NSArray *rows;
@property NSString *path;
@property NSString *boardId;
@property uint64_t generation;
@property BOOL pending;
@end

// The values match Panel in quick.rs.
enum { PromptPanel, IdeaPanel, PanelCount };
static QuickPrompt *panels[PanelCount];
static EventHotKeyRef registeredKeys[PanelCount];
static UInt32 registrations[PanelCount];
static EventHandlerRef installed;
static uint64_t generations;

@implementation QuickPrompt
- (NSPopUpButton *)picker:(NSString *)name width:(CGFloat)width action:(SEL)action {
    NSPopUpButton *button = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    button.bordered = NO;
    button.target = self;
    button.action = action;
    button.accessibilityLabel = name;
    button.toolTip = name;
    button.cell.lineBreakMode = NSLineBreakByTruncatingMiddle;
    [button.widthAnchor constraintEqualToConstant:width].active = YES;
    return button;
}
- (NSString *)defaultHint {
    return self.ideas ? @"Return to save    ⇧ Return for a new line    Esc to hide"
                      : @"Return to send    ⇧ Return for a new line    Esc to hide";
}
- (instancetype)initForIdeas:(BOOL)ideas {
    if (!(self = [super init]))
        return nil;
    _ideas = ideas;
    _panel = [[QuickPanel alloc]
        initWithContentRect:NSMakeRect(0, 0, 622, 196)
                  styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskFullSizeContentView |
                            NSWindowStyleMaskNonactivatingPanel
                    backing:NSBackingStoreBuffered
                      defer:NO];
    _panel.title = ideas ? @"Interlinked Capture Idea" : @"Interlinked Quick Prompt";
    _panel.titleVisibility = NSWindowTitleHidden;
    _panel.titlebarAppearsTransparent = YES;
    _panel.movableByWindowBackground = YES;
    _panel.level = NSFloatingWindowLevel;
    _panel.collectionBehavior =
        NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;
    _panel.hidesOnDeactivate = NO;
    _panel.releasedWhenClosed = NO;
    NSVisualEffectView *surface = [[NSVisualEffectView alloc] initWithFrame:_panel.contentView.bounds];
    surface.material = NSVisualEffectMaterialHUDWindow;
    surface.state = NSVisualEffectStateActive;
    _panel.contentView = surface;
    NSTextField *name = [NSTextField labelWithString:ideas ? @"Capture idea" : @"Interlinked"];
    name.font = [NSFont systemFontOfSize:12 weight:NSFontWeightSemibold];
    _hint = [NSTextField labelWithString:self.defaultHint];
    _hint.font = [NSFont systemFontOfSize:11];
    _hint.textColor = NSColor.secondaryLabelColor;
    _hint.lineBreakMode = NSLineBreakByTruncatingTail;
    NSStackView *header = [NSStackView stackViewWithViews:@[ name, _hint ]];
    header.spacing = 16;
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 582, 86)];
    scroll.drawsBackground = NO;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    _input = [[NSTextView alloc] initWithFrame:scroll.contentView.bounds];
    _input.drawsBackground = NO;
    _input.richText = NO;
    _input.allowsUndo = YES;
    _input.automaticQuoteSubstitutionEnabled = NO;
    _input.automaticDashSubstitutionEnabled = NO;
    _input.automaticTextReplacementEnabled = NO;
    _input.font = [NSFont systemFontOfSize:18];
    _input.textColor = NSColor.labelColor;
    _input.textContainer.lineFragmentPadding = 0;
    _input.textContainer.widthTracksTextView = YES;
    _input.autoresizingMask = NSViewWidthSizable;
    _input.verticallyResizable = YES;
    _input.delegate = self;
    _input.accessibilityLabel = ideas ? @"Idea" : @"Prompt";
    scroll.documentView = _input;
    [scroll.widthAnchor constraintEqualToConstant:582].active = YES;
    [scroll.heightAnchor constraintEqualToConstant:86].active = YES;
    if (ideas) {
        _project = [self picker:@"Board" width:300 action:@selector(changeIdeaBoard:)];
    } else {
        _model = [self picker:@"Model" width:224 action:@selector(changeModel:)];
        _effort = [self picker:@"Reasoning effort" width:119 action:@selector(refocus:)];
        _project = [self picker:@"Project directory" width:160 action:@selector(changeProject:)];
    }
    _send = [NSButton buttonWithTitle:ideas ? @"Save idea" : @"Send" target:self action:@selector(submit:)];
    _send.bezelStyle = NSBezelStyleRounded;
    _send.bezelColor = NSColor.controlAccentColor;
    NSStackView *controls =
        [NSStackView stackViewWithViews:ideas ? @[ _project, _send ] : @[ _model, _effort, _project, _send ]];
    controls.spacing = 5;
    if (ideas)
        controls.distribution = NSStackViewDistributionEqualSpacing;
    NSStackView *stack = [NSStackView stackViewWithViews:@[ header, scroll, controls ]];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 13;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [surface addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.leadingAnchor constraintEqualToAnchor:surface.leadingAnchor constant:20],
        [stack.centerYAnchor constraintEqualToAnchor:surface.centerYAnchor],
        [header.widthAnchor constraintLessThanOrEqualToConstant:582],
        [controls.widthAnchor constraintEqualToConstant:582]
    ]];
    return self;
}
- (void)refocus:(id)sender {
    [self.panel makeFirstResponder:self.input];
}
- (void)toggle {
    if (self.panel.attachedSheet || self.pending)
        return;
    if (self.panel.keyWindow) {
        [self.panel orderOut:nil];
        return;
    }
    NSScreen *screen = NSScreen.mainScreen;
    for (NSScreen *s in NSScreen.screens)
        if (NSPointInRect(NSEvent.mouseLocation, s.frame))
            screen = s;
    NSRect area = screen.visibleFrame;
    [self.panel setFrameOrigin:NSMakePoint(NSMidX(area) - 311, NSMinY(area) + 0.62 * area.size.height - 98)];
    [self.panel makeKeyAndOrderFront:nil];
    [self refocus:nil];
    if (self.ideas) {
        self.generation = ++generations;
        self.send.enabled = self.boardId != nil;
        interlinked_browser_event(self.generation, "quick-idea", nil);
    } else if (!self.input.string.length || !self.rows.count) {
        self.generation = ++generations;
        self.send.enabled = NO;
        interlinked_browser_event(self.generation, "quick-open", self.path);
    }
}
- (void)changeIdeaBoard:(id)sender {
    self.boardId = self.project.selectedItem.representedObject;
    [self refocus:nil];
}
- (void)configureIdeaBoards:(NSDictionary *)options {
    [self.project removeAllItems];
    for (NSDictionary *board in options[@"boards"]) {
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:board[@"name"] action:nil keyEquivalent:@""];
        item.representedObject = board[@"id"];
        [self.project.menu addItem:item];
    }
    NSInteger chosen = self.boardId ? [self.project indexOfItemWithRepresentedObject:self.boardId] : -1;
    if (chosen < 0)
        chosen = [self.project indexOfItemWithRepresentedObject:options[@"board"]];
    [self.project selectItemAtIndex:MAX(chosen, 0)];
    self.boardId = self.project.selectedItem.representedObject;
    self.send.enabled = self.boardId != nil;
}
- (void)changeModel:(id)sender {
    [self.effort removeAllItems];
    [self.effort addItemWithTitle:@"Effort: Auto"];
    for (NSString *level in self.model.selectedItem.representedObject[@"efforts"])
        [self.effort addItemWithTitle:level];
    self.effort.enabled = self.effort.numberOfItems > 1;
    [self refocus:nil];
}
- (void)choosePath:(NSString *)path {
    self.path = path;
    self.boardId = nil;
    self.send.title = @"Send";
    self.model.enabled = YES;
    self.effort.enabled = self.effort.numberOfItems > 1;
    NSInteger index = 0;
    if (path) {
        index = [self.project indexOfItemWithRepresentedObject:path];
        if (index < 0) {
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:path.lastPathComponent
                                                          action:nil
                                                   keyEquivalent:@""];
            item.representedObject = path;
            item.toolTip = path;
            [self.project.menu insertItem:item atIndex:1];
            index = 1;
        }
    }
    [self.project selectItemAtIndex:index];
    self.project.toolTip = path ?: @"New private Scratch workspace";
    [self refocus:nil];
}
- (void)chooseBoard:(NSString *)boardId title:(NSString *)title {
    self.boardId = boardId;
    self.path = nil;
    self.send.title = @"Save idea";
    self.model.enabled = NO;
    self.effort.enabled = NO;
    self.project.toolTip = title ?: @"Save to board backlog";
    [self refocus:nil];
}
- (void)changeProject:(id)sender {
    if (self.project.selectedItem.tag == 2) {
        [self chooseBoard:self.project.selectedItem.representedObject
                    title:self.project.selectedItem.title];
        return;
    }
    if (self.project.selectedItem.tag != 1) {
        [self choosePath:self.project.selectedItem.representedObject];
        interlinked_browser_event(self.generation, "quick-project", self.path);
        return;
    }
    [self choosePath:self.path];
    NSOpenPanel *chooser = NSOpenPanel.openPanel;
    chooser.canChooseFiles = NO;
    chooser.canChooseDirectories = YES;
    chooser.allowsMultipleSelection = NO;
    [chooser beginSheetModalForWindow:self.panel
                    completionHandler:^(NSModalResponse result) {
                      if (result == NSModalResponseOK) {
                          [self choosePath:chooser.URL.path];
                          interlinked_browser_event(self.generation, "quick-project", self.path);
                      }
                      [self refocus:nil];
                    }];
}
- (void)configure:(NSDictionary *)options {
    NSDictionary *old = self.model.selectedItem.representedObject;
    NSString *level = self.effort.titleOfSelectedItem;
    self.rows = options[@"models"];
    [self.model removeAllItems];
    for (NSDictionary *row in self.rows) {
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:row[@"label"] action:nil keyEquivalent:@""];
        item.representedObject = row;
        [self.model.menu addItem:item];
        if ([old[@"id"] isEqual:row[@"id"]])
            [self.model selectItem:item];
    }
    if (!self.model.selectedItem)
        [self.model selectItemAtIndex:0];
    [self changeModel:nil];
    if (level && [self.effort itemWithTitle:level])
        [self.effort selectItemWithTitle:level];
    [self.project removeAllItems];
    [self.project addItemWithTitle:@"Scratch"];
    [self.project addItemWithTitle:@"Choose folder…"];
    self.project.lastItem.tag = 1;
    for (NSString *path in options[@"projects"]) {
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:path.stringByAbbreviatingWithTildeInPath
                                                      action:nil
                                               keyEquivalent:@""];
        item.representedObject = path;
        item.toolTip = path;
        [self.project.menu addItem:item];
    }
    NSArray *boards = options[@"boards"];
    if (boards.count) {
        [self.project.menu addItem:[NSMenuItem separatorItem]];
        for (NSDictionary *board in boards) {
            NSString *title = [NSString stringWithFormat:@"Backlog · %@", board[@"name"]];
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:nil keyEquivalent:@""];
            item.representedObject = board[@"id"];
            item.tag = 2;
            item.toolTip = title;
            [self.project.menu addItem:item];
        }
    }
    if (self.boardId) {
        NSInteger idx = [self.project indexOfItemWithRepresentedObject:self.boardId];
        if (idx >= 0) {
            [self.project selectItemAtIndex:idx];
            [self chooseBoard:self.boardId title:self.project.selectedItem.title];
        } else {
            [self choosePath:self.path];
        }
    } else {
        [self choosePath:self.path];
    }
    self.send.enabled = YES;
}
- (void)submit:(id)sender {
    if (self.pending || !self.send.enabled ||
        ![self.input.string stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]
             .length) {
        NSBeep();
        return;
    }
    self.pending = YES;
    self.input.editable = NO;
    self.send.enabled = self.model.enabled = self.effort.enabled = self.project.enabled = NO;
    if (self.boardId) {
        self.hint.stringValue = @"Saving idea…";
        NSDictionary *payload = @{@"board_id" : self.boardId, @"text" : self.input.string};
        NSData *data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:NULL];
        interlinked_browser_event(self.generation, "quick-board",
                                  [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding]);
        return;
    }
    self.hint.stringValue = @"Preparing workspace…";
    NSDictionary *payload = @{
        @"text" : self.input.string,
        @"path" : self.path ?: NSNull.null,
        @"model" : self.model.selectedItem.representedObject[@"id"],
        @"effort" : self.effort.indexOfSelectedItem > 0 ? self.effort.titleOfSelectedItem : NSNull.null
    };
    NSData *data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:NULL];
    interlinked_browser_event(self.generation, "quick-send",
                              [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding]);
}
- (BOOL)textView:(NSTextView *)view doCommandBySelector:(SEL)command {
    if (command == @selector(cancelOperation:)) {
        if (!self.pending)
            [self.panel orderOut:nil];
        return YES;
    }
    if (command == @selector(insertNewline:) && !view.hasMarkedText) {
        if (NSApp.currentEvent.modifierFlags & NSEventModifierFlagShift)
            [view insertText:@"\n" replacementRange:view.selectedRange];
        else
            [self submit:nil];
        return YES;
    }
    return NO;
}
@end

void interlinked_quick_show(uint8_t panel) {
    if (!panels[panel])
        panels[panel] = [[QuickPrompt alloc] initForIdeas:panel == IdeaPanel];
    [panels[panel] toggle];
}

static OSStatus pressed(__unused EventHandlerCallRef handler, EventRef event, __unused void *context) {
    EventHotKeyID key;
    if (GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL, sizeof(key), NULL, &key) !=
            noErr ||
        key.signature != 'ILQP')
        return eventNotHandledErr;
    for (uint8_t panel = 0; panel < PanelCount; panel++) {
        if (key.id == registrations[panel]) {
            interlinked_quick_show(panel);
            return noErr;
        }
    }
    return eventNotHandledErr;
}

void interlinked_quick_update(uint64_t token, const char *json) {
    QuickPrompt *prompt = nil;
    for (uint8_t panel = 0; panel < PanelCount; panel++)
        if (panels[panel].generation == token)
            prompt = panels[panel];
    if (!prompt)
        return;
    NSDictionary *data =
        [NSJSONSerialization JSONObjectWithData:[@(json) dataUsingEncoding:NSUTF8StringEncoding]
                                        options:0
                                          error:NULL];
    if (data[@"models"]) {
        if (!prompt.pending && !prompt.panel.attachedSheet)
            [prompt configure:data];
        return;
    }
    if (data[@"boards"]) {
        if (!prompt.pending)
            [prompt configureIdeaBoards:data];
        return;
    }
    prompt.pending = NO;
    prompt.send.enabled = prompt.input.editable = prompt.model.enabled = prompt.project.enabled = YES;
    prompt.effort.enabled = prompt.effort.numberOfItems > 1;
    prompt.hint.stringValue = data[@"error"] ?: prompt.defaultHint;
    if (data[@"error"]) {
        [prompt refocus:nil];
        return;
    }
    prompt.input.string = @"";
    [prompt.input.undoManager removeAllActions];
    if (!prompt.ideas) {
        [prompt choosePath:nil];
        [prompt.model selectItemAtIndex:0];
        [prompt changeModel:nil];
    }
    [prompt.panel orderOut:nil];
    if (![data[@"silent"] boolValue])
        [NSApp activateIgnoringOtherApps:YES];
}

bool interlinked_quick_bind(uint8_t panel, uint8_t letter, uint8_t bits, uint64_t profile) {
    static uint64_t current;
    static UInt32 registration;
    if (current != profile) {
        for (uint8_t i = 0; i < PanelCount; i++) {
            [panels[i].panel orderOut:nil];
            panels[i] = nil;
        }
        current = profile;
    }
    registrations[panel] = ++registration;
    if (registeredKeys[panel]) {
        UnregisterEventHotKey(registeredKeys[panel]);
        registeredKeys[panel] = NULL;
    }
    if (!bits)
        return YES;
    if (!installed) {
        EventTypeSpec spec = {kEventClassKeyboard, kEventHotKeyPressed};
        if (InstallApplicationEventHandler(pressed, 1, &spec, NULL, &installed) != noErr)
            return NO;
    }
    // Carbon registers physical keys. Match the ANSI key positions for shortcuts.
    const char *names = "abcdefghijklmnopqrstuvwxyz0123456789 ,./\r";
    const UInt32 codes[] = {0, 11, 8, 2,  14, 3,  5,  4,  34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1,  17, 32,
                            9, 13, 7, 16, 6,  29, 18, 19, 20, 21, 23, 22, 26, 28, 25, 49, 43, 47, 44, 36};
    const char *pos = strchr(names, letter);
    if (!letter || !pos)
        return NO;
    UInt32 mods = (bits & 1 ? cmdKey : 0) | (bits & 2 ? controlKey : 0) | (bits & 4 ? optionKey : 0) |
                  (bits & 8 ? shiftKey : 0);
    EventHotKeyID key = {'ILQP', registrations[panel]};
    return RegisterEventHotKey(codes[pos - names], mods, key, GetApplicationEventTarget(), 0,
                               &registeredKeys[panel]) == noErr;
}
