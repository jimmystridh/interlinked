#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

// The document is controlled by Interlinked. Its only untrusted content lives
// in a sandboxed srcdoc frame. Only a managed app gets a main-frame tool bridge.
@interface InterlinkedPreview : NSObject <WKNavigationDelegate, WKUIDelegate, NSWindowDelegate, WKScriptMessageHandlerWithReply>
@property(nonatomic) uint64_t token;
@property(nonatomic,copy) void (^pending)(id,NSString *);
@property(nonatomic,strong) NSWindow *window;
@property(nonatomic,strong) WKWebView *view;
@property(nonatomic) BOOL loaded;
@property(nonatomic) BOOL frameLoaded;
@end

static NSMutableSet<InterlinkedPreview *> *previews;

extern void interlinked_browser_event(uint64_t,const char *,NSString *);
@implementation InterlinkedPreview
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message replyHandler:(void (^)(id, NSString *))reply {
    if(!message.frameInfo.mainFrame || !self.token || self.pending || ![message.body isKindOfClass:NSString.class] || [message.body length]>32768){
        reply(nil,@"Unavailable");return;
    }
    self.pending=reply;
    interlinked_browser_event(self.token,"mcp-tool",message.body);
}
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
    if(self.token){
        interlinked_browser_event(self.token,"mcp-close",@"");
        [self.view.configuration.userContentController removeScriptMessageHandlerForName:@"ilTool" contentWorld:WKContentWorld.pageWorld];
        if(self.pending)self.pending(nil,@"Closed");
        self.pending=nil;
    }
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

void interlinked_app_result(uint64_t token,const char *result){
    NSString *data=result ? @(result) : nil;
    dispatch_async(dispatch_get_main_queue(),^{
        for(InterlinkedPreview *preview in previews) {
            if(preview.token!=token||!preview.pending) continue;
            preview.pending(data,data ? nil : @"Declined");
            preview.pending=nil;break;
        }
    });
}
bool interlinked_tool_confirm(const char *server,const char *tool,const char *args){
    if (!NSThread.isMainThread) return false;
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"Run an MCP tool?";
    alert.informativeText=[NSString stringWithFormat:@"Server: %@\nTool: %@\nReview the arguments. The tool may change data or send information to the server.",@(server),@(tool)];
    NSScrollView *scroll=[[NSScrollView alloc] initWithFrame:NSMakeRect(0,0,410,180)];
    NSTextView *text=[[NSTextView alloc] initWithFrame:scroll.bounds];
    text.string=@(args);text.editable=NO;text.font=[NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular];
    scroll.documentView=text;scroll.hasVerticalScroller=YES;alert.accessoryView=scroll;
    [alert addButtonWithTitle:@"Cancel"];[alert addButtonWithTitle:@"Allow once"];
    return [alert runModal]==NSAlertSecondButtonReturn;
}
void interlinked_preview(const char *html, bool app,uint64_t token) {
    NSString *page = @(html);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!previews) previews = [NSMutableSet new];
        if (previews.count >= 8) { if(token)interlinked_browser_event(token,"mcp-close",@"");NSBeep(); return; }
        InterlinkedPreview *preview = [InterlinkedPreview new];
        [previews addObject:preview];
        if(token){
            preview.token=token;
            [preview.view.configuration.userContentController addScriptMessageHandlerWithReply:preview contentWorld:WKContentWorld.pageWorld name:@"ilTool"];
        }
        NSWindow *window = [[NSWindow alloc] initWithContentRect:preview.view.frame
            styleMask:(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable)
            backing:NSBackingStoreBuffered defer:NO];
        preview.window = window;
        window.releasedWhenClosed = NO;
        window.minSize = NSMakeSize(360,270);
        window.title = token ? @"MCP app · Confirm each call" : app ? @"MCP app · Offline preview" : @"Visual reply · Offline preview";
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

#import <PDFKit/PDFKit.h>

void interlinked_show_pdf(const char *base64) {
    NSData *data = [[NSData alloc] initWithBase64EncodedString:@(base64) options:0];
    dispatch_async(dispatch_get_main_queue(), ^{
        PDFDocument *doc = [[PDFDocument alloc] initWithData:data];
        if (!doc) { NSBeep(); return; }
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,860,740)
           styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskResizable|NSWindowStyleMaskMiniaturizable
           backing:NSBackingStoreBuffered defer:NO];
        PDFView *pdf = [[PDFView alloc] initWithFrame:window.contentView.bounds];
        pdf.document = doc;
        pdf.autoScales = YES;
        window.title = @"Interlinked · PDF";
        window.contentView = pdf;
        window.releasedWhenClosed = NO;
        NSWindowController *controller = [[NSWindowController alloc] initWithWindow:window];
        __block id observer;
        observer = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification object:window queue:nil usingBlock:^(__unused NSNotification *event) {
            controller.window.contentView = nil;
            [NSNotificationCenter.defaultCenter removeObserver:observer];
            observer = nil;
        }];
        [window center];
        [controller showWindow:nil];
    });
}
