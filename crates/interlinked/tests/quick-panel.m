// Run this standalone fixture in a Mac login session with Interlinked quit.
// clang -fobjc-arc -fblocks -framework AppKit -framework Carbon tests/quick-panel.m -o /tmp/quick-panel &&
// /tmp/quick-panel
// Pass a path to also write a picture of the idea panel.
#import "../quick.m"
static NSDictionary *submitted;
static int sends;
void interlinked_browser_event(uint64_t token, const char *kind, NSString *message) {
    if (!strcmp(kind, "quick-open")) {
        interlinked_quick_update(token,
                                 "{\"models\":[{\"label\":\"Auto · GPT-6.3 "
                                 "Astra\",\"id\":null,\"efforts\":[\"low\",\"high\"]},{\"label\":\"Claude · "
                                 "Sonnet\",\"id\":{\"slug\":\"sonnet\"},\"efforts\":[\"high\"]}],"
                                 "\"projects\":[\"/tmp/project\"]}");
    } else if (!strcmp(kind, "quick-idea")) {
        interlinked_quick_update(token, "{\"boards\":[{\"id\":\"a\",\"name\":\"Interlinked\"},{\"id\":\"b\","
                                        "\"name\":\"Visma administration\"}],\"board\":\"b\"}");
    } else {
        submitted = [NSJSONSerialization JSONObjectWithData:[message dataUsingEncoding:NSUTF8StringEncoding]
                                                    options:0
                                                      error:NULL];
        sends++;
    }
}
static void simulateHotkey(uint8_t panel) {
    EventRef event;
    EventHotKeyID key = {'ILQP', registrations[panel]};
    assert(CreateEvent(NULL, kEventClassKeyboard, kEventHotKeyPressed, GetCurrentEventTime(), 0, &event) ==
           noErr);
    assert(SetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, sizeof(key), &key) == noErr);
    assert(SendEventToEventTarget(event, GetApplicationEventTarget()) == noErr);
    ReleaseEvent(event);
}
static void checkIdeaPanel(const char *picture) {
    assert(interlinked_quick_bind(IdeaPanel, 'i', 6, 72));
    simulateHotkey(IdeaPanel);
    QuickPrompt *idea = panels[IdeaPanel];
    assert(idea.panel.visible && idea.panel.firstResponder == idea.input);
    assert(idea.project.numberOfItems == 2 && [idea.boardId isEqual:@"b"]);
    idea.input.string = @"Capture ideas from anywhere on the computer";
    if (picture) {
        NSView *view = idea.panel.contentView;
        [view layoutSubtreeIfNeeded];
        NSBitmapImageRep *image = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
        [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
        [[image representationUsingType:NSBitmapImageFileTypePNG
                             properties:@{}] writeToFile:@(picture)
                                              atomically:YES];
    }
    [idea.project selectItemAtIndex:0];
    [idea changeIdeaBoard:nil];
    [idea textView:idea.input doCommandBySelector:@selector(cancelOperation:)];
    simulateHotkey(IdeaPanel);
    assert(idea.input.string.length && [idea.boardId isEqual:@"a"]);
    int before = sends;
    [idea submit:nil];
    [idea submit:nil];
    assert(sends == before + 1 && [submitted[@"board_id"] isEqual:@"a"]);
    interlinked_quick_update(idea.generation, "{\"error\":\"Retry\"}");
    assert(idea.panel.visible && idea.input.editable && [idea.hint.stringValue isEqual:@"Retry"]);
    [idea submit:nil];
    interlinked_quick_update(idea.generation, "{\"silent\":true}");
    assert(!idea.panel.visible && !idea.input.string.length && [idea.boardId isEqual:@"a"]);
    assert([idea.hint.stringValue isEqual:idea.defaultHint]);
}
int main(int count, const char **arguments) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp finishLaunching];
        assert(interlinked_quick_bind(PromptPanel, ' ', 6, 72));
        simulateHotkey(PromptPanel);
        QuickPrompt *prompt = panels[PromptPanel];
        assert(prompt.panel.firstResponder == prompt.input);
        assert(prompt.model.indexOfSelectedItem == 0);
        prompt.input.string = @"Explain this test failure";
        [prompt textView:prompt.input doCommandBySelector:@selector(cancelOperation:)];
        assert(!prompt.panel.visible);
        simulateHotkey(PromptPanel);
        assert(prompt.input.string.length);
        [prompt submit:nil];
        assert(submitted[@"model"] == NSNull.null && submitted[@"path"] == NSNull.null);
        interlinked_quick_update(prompt.generation, "{\"error\":\"Retry\"}");
        assert(prompt.input.editable && prompt.input.string.length);
        [prompt.model selectItemAtIndex:1];
        [prompt changeModel:nil];
        [prompt.effort selectItemAtIndex:1];
        [prompt choosePath:@"/tmp/project"];
        checkIdeaPanel(count > 1 ? arguments[1] : NULL);
        int before = sends;
        [prompt submit:nil];
        [prompt submit:nil];
        assert(sends == before + 1 && [submitted[@"effort"] isEqual:@"high"] &&
               [submitted[@"path"] isEqual:@"/tmp/project"] &&
               [submitted[@"model"][@"slug"] isEqual:@"sonnet"]);
        interlinked_quick_update(prompt.generation, "{}");
        assert(!prompt.panel.visible && !prompt.input.string.length && prompt.path == nil);
        assert(interlinked_quick_bind(PromptPanel, 0, 0, 73) && !panels[IdeaPanel]);
        puts("PASS");
    }
}
