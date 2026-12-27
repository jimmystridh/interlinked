#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

// The document is controlled by Interlinked. Its only untrusted content lives
// in a sandboxed srcdoc frame, with no script message handler into the app.
@interface InterlinkedPreview : NSObject <WKNavigationDelegate, WKUIDelegate, NSWindowDelegate>
@property(nonatomic,strong) NSWindow *window;
@property(nonatomic,strong) WKWebView *view;
@property(nonatomic) BOOL loaded;
@property(nonatomic) BOOL frameLoaded;
@end

static NSMutableSet<InterlinkedPreview *> *previews;

@implementation InterlinkedPreview
- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action
        decisionHandler:(void (^)(WKNavigationActionPolicy))handler {
    NSString *url = action.request.URL.absoluteString;
    BOOL allow = NO;
    if (action.targetFrame.mainFrame && !self.loaded && [url isEqual:@"about:blank"]) {
        self.loaded = YES;
        allow = YES;
    } else if (action.targetFrame && !action.targetFrame.mainFrame && !self.frameLoaded &&
               [url isEqual:@"about:srcdoc"]) {
        self.frameLoaded = YES;
        allow = YES;
    }
    handler(allow && !action.shouldPerformDownload ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)webView runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters
        initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSArray<NSURL *> *))completionHandler {
    completionHandler(nil);
}
- (void)webView:(WKWebView *)webView requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
        initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type
        decisionHandler:(void (^)(WKPermissionDecision))decisionHandler {
    decisionHandler(WKPermissionDecisionDeny);
}
- (void)windowWillClose:(NSNotification *)notification {
    [self.view stopLoading];
    self.view.navigationDelegate = nil;
    self.view.UIDelegate = nil;
    self.window.contentView = nil;
    [previews removeObject:self];
}
- (instancetype)init {
    if ((self = [super init])) {
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        config.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
        config.preferences.javaScriptCanOpenWindowsAutomatically = NO;
        config.allowsAirPlayForMediaPlayback = NO;
        config.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeAll;
        // CSP blocks fetches. Disable peer-to-peer channels separately before
        // any document code runs, including code in nested frames.
        NSString *guard = @"for(const k of ['RTCPeerConnection','webkitRTCPeerConnection','WebTransport'])"
                           "{Object.defineProperty(window,k,{value:undefined,writable:false,configurable:false})}";
        [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:guard
            injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:NO]];
        self.view = [[WKWebView alloc] initWithFrame:NSMakeRect(0,0,850,590) configuration:config];
        self.view.navigationDelegate = self;
        self.view.UIDelegate = self;
    }
    return self;
}
@end

void interlinked_preview(const char *html, bool app) {
    NSString *page = @(html);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!previews) previews = [NSMutableSet new];
        if (previews.count >= 8) { NSBeep(); return; }
        InterlinkedPreview *preview = [InterlinkedPreview new];
        [previews addObject:preview];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:preview.view.frame
            styleMask:(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable)
            backing:NSBackingStoreBuffered defer:NO];
        preview.window = window;
        window.releasedWhenClosed = NO;
        window.minSize = NSMakeSize(360,270);
        window.title = app ? @"MCP app · Offline preview" : @"Visual reply · Offline preview";
        window.contentView = preview.view;
        window.delegate = preview;
        [window center];
        [window makeKeyAndOrderFront:nil];
        [preview.view loadHTMLString:page baseURL:nil];
    });
}

bool interlinked_confirm_app(const char *text) {
    if (!NSThread.isMainThread) return false;
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"Load MCP app";
    alert.informativeText = @(text);
    [alert addButtonWithTitle:@"Cancel"];
    [alert addButtonWithTitle:@"Load app"];
    return [alert runModal] == NSAlertSecondButtonReturn;
}
