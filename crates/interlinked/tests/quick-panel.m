// Run this standalone fixture in a Mac login session with Interlinked quit.
// clang -fobjc-arc -fblocks -framework AppKit -framework Carbon tests/quick-panel.m -o /tmp/quick-panel &&
// /tmp/quick-panel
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
    } else {
        submitted = [NSJSONSerialization JSONObjectWithData:[message dataUsingEncoding:NSUTF8StringEncoding]
                                                    options:0
                                                      error:NULL];
        sends++;
    }
}
static void simulateHotkey(void) {
    EventRef event;
    EventHotKeyID key = {'ILQP', registration};
    assert(CreateEvent(NULL, kEventClassKeyboard, kEventHotKeyPressed, GetCurrentEventTime(), 0, &event) ==
           noErr);
    assert(SetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, sizeof(key), &key) == noErr);
    assert(SendEventToEventTarget(event, GetApplicationEventTarget()) == noErr);
    ReleaseEvent(event);
}
int main() {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp finishLaunching];
        assert(interlinked_quick_bind(' ', 6, 72));
        simulateHotkey();
        assert(prompt.panel.firstResponder == prompt.input);
        assert(prompt.model.indexOfSelectedItem == 0);
        prompt.input.string = @"Explain this test failure";
        [prompt textView:prompt.input doCommandBySelector:@selector(cancelOperation:)];
        assert(!prompt.panel.visible);
        simulateHotkey();
        assert(prompt.input.string.length);
        [prompt submit:nil];
        assert(submitted[@"model"] == NSNull.null && submitted[@"path"] == NSNull.null);
        interlinked_quick_update(prompt.generation, "{\"error\":\"Retry\"}");
        assert(prompt.input.editable && prompt.input.string.length);
        [prompt.model selectItemAtIndex:1];
        [prompt changeModel:nil];
        [prompt.effort selectItemAtIndex:1];
        [prompt choosePath:@"/tmp/project"];
        [prompt submit:nil];
        [prompt submit:nil];
        assert(sends == 2 && [submitted[@"effort"] isEqual:@"high"] &&
               [submitted[@"path"] isEqual:@"/tmp/project"] &&
               [submitted[@"model"][@"slug"] isEqual:@"sonnet"]);
        interlinked_quick_update(prompt.generation, "{}");
        assert(!prompt.panel.visible && !prompt.input.string.length && prompt.path == nil);
        assert(interlinked_quick_bind(0, 0, 73));
        puts("PASS");
    }
}
