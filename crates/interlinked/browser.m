#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <ImageIO/ImageIO.h>

extern void interlinked_browser_event(uint64_t, const char *, NSString *);
static NSString *jsonText(id value) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:0 error:nil];
    return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"{}";
}
static BOOL webURL(NSURL *url) {
    return url.host.length && !url.user && !url.password &&
        ([url.scheme.lowercaseString isEqual:@"http"] || [url.scheme.lowercaseString isEqual:@"https"]);
}
static BOOL sameOrigin(NSURL *a, NSURL *b) {
    return webURL(a) && webURL(b) && [a.scheme.lowercaseString isEqual:b.scheme.lowercaseString] &&
       [a.host.lowercaseString isEqual:b.host.lowercaseString] && a.port.intValue == b.port.intValue;
}
static NSString *png(NSImage *image) {
    CGImageRef ref=[image CGImageForProposedRect:NULL context:nil hints:nil];
    if (!ref) return nil;
    NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithCGImage:ref];
    return [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] base64EncodedStringWithOptions:0];
}

@interface ILBrowser : NSObject <NSWindowDelegate,WKNavigationDelegate,WKUIDelegate,WKScriptMessageHandler>
@property(nonatomic) uint64_t token;
@property(nonatomic,strong) NSWindow *window;
@property(nonatomic,strong) WKWebView *web;
@property(nonatomic,strong) WKContentWorld *world;
@property(nonatomic,strong) NSTextField *address,*status;
@property(nonatomic,strong) NSButton *agent,*record,*phone;
@property(nonatomic,strong) NSURL *phoneSite;
@property(nonatomic,strong) NSURL *start,*original,*allowed;
@property(nonatomic,strong) NSString *destination,*profileName;
@property(nonatomic,strong) NSLayoutConstraint *pageWidth;
@property(nonatomic,strong) NSPopUpButton *viewport;
@property(nonatomic,strong) NSMutableArray *frames;
@property(nonatomic,strong) NSTimer *timer;
@property(nonatomic) BOOL tunnel, taking, closed;
@end
static NSMutableDictionary<NSNumber *,ILBrowser *> *tabs;

@implementation ILBrowser
- (void)emit:(const char *)kind value:(id)message {
    interlinked_browser_event(self.token,kind,jsonText(message));
}
- (NSButton *)button:(NSString *)label action:(SEL)action {
    NSButton *button=[NSButton buttonWithTitle:label target:self action:action];
    button.bezelStyle=NSBezelStyleRounded;
    button.controlSize=NSControlSizeRegular;
    return button;
}
- (void)open:(NSDictionary *)spec script:(NSString *)script {
    self.start=[NSURL URLWithString:spec[@"url"]];
    self.original=[NSURL URLWithString:spec[@"original"]];
    self.tunnel=[spec[@"tunnel"] boolValue];
    self.destination=self.tunnel ? spec[@"remote"] : @"This Mac";
    self.world=[WKContentWorld worldWithName:@"InterlinkedBrowser"];
    WKWebViewConfiguration *config=[WKWebViewConfiguration new];
    config.websiteDataStore=WKWebsiteDataStore.nonPersistentDataStore;
    self.profileName=@"";
    if (@available(macOS 14,*)) {
        if (!self.tunnel && [spec[@"profile"] length]) {
            self.profileName=spec[@"profile"];
            NSString *key=[NSString stringWithFormat:@"Interlinked.Web.%@.%@",spec[@"account"],self.profileName];
            NSUserDefaults *settings=NSUserDefaults.standardUserDefaults;
            NSUUID *profile=[[NSUUID alloc] initWithUUIDString:[settings stringForKey:key] ?: @""];
            if (!profile) {profile=NSUUID.UUID; [settings setObject:profile.UUIDString forKey:key];}
            config.websiteDataStore=[WKWebsiteDataStore dataStoreForIdentifier:profile];
        }
    }
    config.preferences.javaScriptCanOpenWindowsAutomatically=NO;
    [config.userContentController addScriptMessageHandler:self contentWorld:self.world name:@"selection"];
    [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:script
        injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES inContentWorld:self.world]];
    self.web=[[WKWebView alloc] initWithFrame:NSZeroRect configuration:config];
    self.web.navigationDelegate=self;
    self.web.UIDelegate=self;
    self.web.allowsBackForwardNavigationGestures=YES;
    if (@available(macOS 13.3,*)) self.web.inspectable=YES;
    NSWindow *win=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,1040,720)
       styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskResizable
       backing:NSBackingStoreBuffered defer:NO];
    self.window=win;
    win.releasedWhenClosed=NO;
    win.delegate=self;
    win.title=[NSString stringWithFormat:@"Interlinked Browser · %@", self.destination];
    win.minSize=NSMakeSize(790,350);
    win.tabbingMode=NSWindowTabbingModeDisallowed;
    win.title=[win.title stringByAppendingFormat:@" · %@",self.profileName.length ? self.profileName : @"Private"];
    self.address=[NSTextField textFieldWithString:self.original.absoluteString];
    self.address.bezelStyle=NSTextFieldRoundedBezel;
    self.address.target=self;
    ((NSTextFieldCell *)self.address.cell).sendsActionOnEndEditing=NO;
    self.address.action=@selector(navigate:);
    self.address.lineBreakMode=NSLineBreakByTruncatingTail;
    [self.address setContentCompressionResistancePriority:200 forOrientation:NSLayoutConstraintOrientationHorizontal];
    self.agent=[self button:@"Allow agent…" action:@selector(share:)];
    self.record=[self button:@"Record" action:@selector(recordClip:)];
    NSStackView *bar=[NSStackView stackViewWithViews:@[
        [self button:@"‹" action:@selector(back:)],[self button:@"›" action:@selector(forward:)],
        [self button:@"Reload" action:@selector(reload:)], self.address,
        [self button:@"Pick" action:@selector(pick:)],[self button:@"Annotate" action:@selector(mark:)],
        [self button:@"Capture" action:@selector(capture:)],self.record,self.agent]];
    bar.orientation=NSUserInterfaceLayoutOrientationHorizontal;
    bar.spacing=5;
    self.status=[NSTextField labelWithString:@"Opening preview…"];
    self.status.textColor=NSColor.secondaryLabelColor;
    self.status.font=[NSFont systemFontOfSize:11];
    self.status.lineBreakMode=NSLineBreakByTruncatingTail;
    NSView *body=win.contentView;
    self.viewport=[[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    [self.viewport addItemsWithTitles:@[@"Fill",@"Phone · 390",@"Phone wide · 844",@"Tablet · 768",@"Tablet wide · 1024"]];
    self.viewport.target=self; self.viewport.action=@selector(resizePage:);
    NSStackView *tools=[NSStackView stackViewWithViews:@[
        [self button:@"+ Tab" action:@selector(newTab:)], self.viewport,
        [self button:@"−" action:@selector(zoomOut:)],[self button:@"100%" action:@selector(resetZoom:)],[self button:@"+" action:@selector(zoomIn:)]]];
    if (@available(macOS 14,*)) {
        if (!self.tunnel) [tools addArrangedSubview:[self button:@"Profile…" action:@selector(profile:)]];
    }
    self.phone=[self button:@"Share to phone…" action:@selector(phoneShare:)];
    [tools addArrangedSubview:self.phone];
    if (!self.tunnel) [tools addArrangedSubview:[self button:@"Import cookies…" action:@selector(importCookies:)]];
    [self.status setContentCompressionResistancePriority:150 forOrientation:NSLayoutConstraintOrientationHorizontal];
    self.pageWidth=[self.web.widthAnchor constraintEqualToAnchor:body.widthAnchor];
    self.pageWidth.active=NO;
    for(NSView *v in @[bar,self.web,self.status,tools]) {
        v.translatesAutoresizingMaskIntoConstraints=NO;
        [body addSubview:v];
    }
    [NSLayoutConstraint activateConstraints:@[
        [bar.leadingAnchor constraintEqualToAnchor:body.leadingAnchor constant:10],
        [bar.topAnchor constraintEqualToAnchor:body.topAnchor constant:8],
        [bar.trailingAnchor constraintEqualToAnchor:body.trailingAnchor constant:-10],
        [self.web.centerXAnchor constraintEqualToAnchor:body.centerXAnchor],
        self.pageWidth,
        [tools.trailingAnchor constraintEqualToAnchor:body.trailingAnchor constant:-8],
        [tools.bottomAnchor constraintEqualToAnchor:body.bottomAnchor constant:-6],
        [tools.heightAnchor constraintEqualToConstant:26],
        [self.web.topAnchor constraintEqualToAnchor:bar.bottomAnchor constant:8],
        [self.web.bottomAnchor constraintEqualToAnchor:tools.topAnchor constant:-5],
        [self.status.leadingAnchor constraintEqualToAnchor:body.leadingAnchor constant:12],
        [self.status.trailingAnchor constraintEqualToAnchor:tools.leadingAnchor constant:-8],
        [self.status.centerYAnchor constraintEqualToAnchor:tools.centerYAnchor]
    ]];
    [win center];
    ILBrowser *parent=tabs[spec[@"parent"] ?: @0];
    if (parent) {
        win.tabbingMode=NSWindowTabbingModePreferred;
        parent.window.tabbingMode=NSWindowTabbingModePreferred;
        [parent.window addTabbedWindow:win ordered:NSWindowAbove];
    }
    [win makeKeyAndOrderFront:nil];
    [self.web loadRequest:[NSURLRequest requestWithURL:self.start]];
}
- (void)resizePage:(id)sender {
    CGFloat widths[]={0,390,844,768,1024};
    CGFloat width=widths[self.viewport.indexOfSelectedItem];
    NSWindow *win=self.window;
    if (width>win.contentView.bounds.size.width) [win setContentSize:NSMakeSize(width,win.contentView.bounds.size.height)];
    self.pageWidth.active=NO;
    self.pageWidth=width ? [self.web.widthAnchor constraintEqualToConstant:width] : [self.web.widthAnchor constraintEqualToAnchor:win.contentView.widthAnchor];
    self.pageWidth.active=YES;
    win.minSize=NSMakeSize(MAX(width,790),350);
}
- (void)zoomIn:(id)sender { self.web.pageZoom=MIN(2.5,self.web.pageZoom+0.1); }
- (void)resetZoom:(id)sender { self.web.pageZoom=1; }
- (void)zoomOut:(id)sender { self.web.pageZoom=MAX(0.5,self.web.pageZoom-0.1); }
- (void)newTab:(id)sender {
    [self emit:"browser-tab" value:@{@"url":self.displayURL.absoluteString,@"profile":self.profileName}];
}
- (void)profile:(id)sender {
    NSAlert *prompt=[NSAlert new];
    prompt.messageText=@"Open in a browser profile";
    prompt.informativeText=@"A named profile keeps cookies and site data between visits. Reuse its name to reopen it. Leave blank for a private tab.";
    NSTextField *name=[NSTextField textFieldWithString:self.profileName];
    name.frame=NSMakeRect(0,0,320,26);
    prompt.accessoryView=name;
    [prompt addButtonWithTitle:@"Open tab"];[prompt addButtonWithTitle:@"Cancel"];
    [prompt beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result) {
        if(result==NSAlertFirstButtonReturn && name.stringValue.length<=80)
            [self emit:"browser-tab" value:@{@"url":self.displayURL.absoluteString,@"profile":name.stringValue}];
    }];
}
- (void)importCookies:(id)sender {
    NSURL *url=self.web.URL;
    if (![url.scheme isEqual:@"https"] || self.tunnel) { self.status.stringValue=@"Open an HTTPS site to import its cookies."; return; }
    [self revoke];
    [self stopPhone];
    NSOpenPanel *panel=NSOpenPanel.openPanel;
    panel.message=[NSString stringWithFormat:@"Choose a Netscape cookies.txt export for %@. Only matching cookies will be imported into this tab’s profile.",url.host];
    [panel beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse r){
        if(r!=NSModalResponseOK || !sameOrigin(url,self.web.URL) || self.allowed)return;
        NSNumber *size;
        if(![panel.URL getResourceValue:&size forKey:NSURLFileSizeKey error:nil] || size.unsignedLongLongValue>2097152)return;
        NSString *text=[NSString stringWithContentsOfURL:panel.URL encoding:NSUTF8StringEncoding error:nil];
        NSInteger count=0;
        dispatch_group_t group=dispatch_group_create();
        for(NSString *line in [text componentsSeparatedByCharactersInSet:NSCharacterSet.newlineCharacterSet]){
            BOOL httpOnly=[line hasPrefix:@"#HttpOnly_"];
            if ([line hasPrefix:@"#"]&&!httpOnly)continue;
            NSArray *f=[(httpOnly?[line substringFromIndex:10]:line) componentsSeparatedByString:@"\t"];
            if(f.count!=7||![f[5] length]||![f[2] hasPrefix:@"/"])continue;
            NSString *domain=[f[0] lowercaseString];
            if([domain hasPrefix:@"."])domain=[domain substringFromIndex:1];
            if(![domain isEqual:url.host.lowercaseString])continue;
            NSMutableDictionary *properties=[@{NSHTTPCookieOriginURL:url,NSHTTPCookieName:f[5],NSHTTPCookieValue:f[6],NSHTTPCookiePath:f[2],NSHTTPCookieSecure:@"TRUE"} mutableCopy];
            if (httpOnly) properties[@"HttpOnly"]=@"TRUE";
            if ([f[4] doubleValue]>0) properties[NSHTTPCookieExpires]=[NSDate dateWithTimeIntervalSince1970:[f[4] doubleValue]];
            NSHTTPCookie *cookie=[NSHTTPCookie cookieWithProperties:properties];
            if(!cookie || (httpOnly&&!cookie.HTTPOnly))continue;
            dispatch_group_enter(group);
            [self.web.configuration.websiteDataStore.httpCookieStore setCookie:cookie completionHandler:^{dispatch_group_leave(group);}];
            if(++count>=300)break;
        }
        dispatch_group_notify(group,dispatch_get_main_queue(),^{
            self.status.stringValue=[NSString stringWithFormat:@"Imported %ld cookies. Reload to sign in.",(long)count];
        });
    }];
}
- (NSURL *)displayURL {
    return [self originalURL:self.web.URL ?: self.start];
}
- (NSURL *)originalURL:(NSURL *)url {
    if (!self.tunnel || !sameOrigin(self.start,url)) return url;
    NSURLComponents *c=[NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:YES];
    c.host=self.original.host;
    c.port=self.original.port;
    return c.URL;
}
- (NSURL *)resolve:(NSString *)value {
    NSURL *url=[NSURL URLWithString:value relativeToURL:self.displayURL].absoluteURL;
    if (!webURL(url)) return nil;
    if (self.tunnel && sameOrigin(self.original,url)) {
        NSURLComponents *c=[NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:YES];
        c.host=self.start.host;
        c.port=self.start.port;
        url=c.URL;
    }
    return self.tunnel && !sameOrigin(url,self.start) ? nil : url;
}
- (void)navigate:(id)sender {
    NSString *s=[self.address.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (![s containsString:@"://"] && ![s hasPrefix:@"/"]) s=[@"http://" stringByAppendingString:s];
    NSURL *url=[self resolve:s];
    if (!url) {self.status.stringValue=@"Use a web address. Open another remote port with /browser in the session.";return;}
    [self.web loadRequest:[NSURLRequest requestWithURL:url]];
}
- (void)stopPhone {
    if(!self.phoneSite)return;
    self.phoneSite=nil;
    self.phone.title=@"Share to phone…";
    [self emit:"browser-phone" value:@{}];
}
- (void)phoneShare:(id)sender {
    if(self.phoneSite){[self stopPhone];return;}
    NSURL *site=self.web.URL;
    if(!webURL(site)||self.web.loading)return;
    NSAlert *ask=[NSAlert new];
    ask.messageText=@"Share a live view with the paired phone?";
    ask.informativeText=[NSString stringWithFormat:@"Everything visible in this tab on %@ will be streamed, including signed-in pages. Sharing stops when you leave this site or close the tab.",self.displayURL.host];
    [ask addButtonWithTitle:@"Share tab"];[ask addButtonWithTitle:@"Cancel"];
    if([ask runModal]!=NSAlertFirstButtonReturn||!sameOrigin(site,self.web.URL))return;
    self.phoneSite=site;
    self.phone.title=@"Stop sharing";
    NSURLComponents *parts=[NSURLComponents componentsWithURL:self.displayURL resolvingAgainstBaseURL:NO];
    parts.query=nil;parts.fragment=nil;parts.path=@"/";
    [self emit:"browser-phone" value:@{@"url":parts.string?:@"about:blank"}];
}
- (void)back:(id)sender {[self.web goBack];}
- (void)forward:(id)sender {[self.web goForward];}
- (void)reload:(id)sender {if (self.web.URL) [self.web reload]; else [self navigate:sender];}
- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action
        decisionHandler:(void (^)(WKNavigationActionPolicy))handler {
    NSURL *url=action.request.URL;
    if (action.navigationType==WKNavigationTypeLinkActivated &&
        (action.modifierFlags & NSEventModifierFlagCommand)) {
        handler(WKNavigationActionPolicyCancel);
        if (!action.shouldPerformDownload && webURL(url)) {
            [self emit:"browser-external" value:@{@"url":[self originalURL:url].absoluteString}];
        }
        return;
    }
    BOOL main=action.targetFrame.mainFrame;
    BOOL allow=action.targetFrame && !action.shouldPerformDownload && webURL(url);
    if(main && self.phoneSite && !sameOrigin(self.phoneSite,url))[self stopPhone];
    if (main && self.tunnel && !sameOrigin(url,self.start)) allow=NO;
    if (main && self.allowed && !sameOrigin(url,self.allowed)) {
        allow=NO;
        self.status.stringValue=@"Take control before leaving the shared site.";
    }
    handler(allow?WKNavigationActionPolicyAllow:WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    self.address.stringValue=self.displayURL.absoluteString ?: @"";
    if (self.phoneSite && !sameOrigin(self.phoneSite,self.web.URL))[self stopPhone];
    if (self.allowed && !sameOrigin(self.allowed,self.web.URL)) [self revoke];
    self.status.stringValue=self.allowed ? @"Agent enabled for this site · Take control to revoke access" :
       [NSString stringWithFormat:@"%@ · Pick an element or drag a region to add feedback to your draft.",self.destination];
}
- (void)webView:(WKWebView *)webView didFailProvisionalNavigation:(WKNavigation *)nav withError:(NSError *)error {
    if (error.code!=NSURLErrorCancelled) self.status.stringValue=error.localizedDescription;
}
- (void)webView:(WKWebView *)webView runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters
        initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSArray<NSURL *> *))completionHandler {completionHandler(nil);}
- (void)webView:(WKWebView *)webView requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
        initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type
        decisionHandler:(void (^)(WKPermissionDecision))decisionHandler {decisionHandler(WKPermissionDecisionDeny);}

- (void)mode:(NSString *)kind {
    [self.web callAsyncJavaScript:@"window.ilMode(kind)" arguments:@{@"kind":kind} inFrame:nil inContentWorld:self.world completionHandler:nil];
}
- (void)pick:(id)sender {[self mode:@"pick"]; self.status.stringValue=@"Select an element · Escape cancels";}
- (void)mark:(id)sender {[self mode:@"mark"]; self.status.stringValue=@"Drag a rectangle around an area · Escape cancels";}
- (void)capture:(id)sender {[self annotate:@{}];}
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    if (!message.frameInfo.mainFrame || ![message.body isKindOfClass:NSDictionary.class]) return;
    if (message.body[@"cancel"]) { self.status.stringValue=@"Selection cancelled";return; }
    [self annotate:message.body];
}
- (NSString *)pageLabel {
    NSURLComponents *c=[NSURLComponents componentsWithURL:self.displayURL resolvingAgainstBaseURL:YES];
    c.query=nil;c.fragment=nil;
    return c.string ?: @"Browser";
}
- (void)annotate:(NSDictionary *)selection {
    NSString *label=self.pageLabel;
    [self.web takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *image,__unused NSError *error){
        [self mode:@""];
        if (self.closed) return;
        NSString *file=png(image);
        if (!file) { self.status.stringValue=@"Capture failed"; return; }
        NSAlert *prompt=[NSAlert new];
        prompt.messageText=@"Add to session draft";
        NSString *detail=selection.count ? jsonText(selection) : @"Viewport screenshot";
        prompt.informativeText=[NSString stringWithFormat:@"%@\n%@",label,detail];
        NSTextField *field=[[NSTextField alloc] initWithFrame:NSMakeRect(0,0,400,28)];
        field.placeholderString=@"Add a note for the agent";
        prompt.accessoryView=field;
        prompt.window.initialFirstResponder=field;
        [prompt addButtonWithTitle:@"Add to draft"]; [prompt addButtonWithTitle:@"Cancel"];
        [prompt beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result){
            if (result!=NSAlertFirstButtonReturn) return;
            [self emit:"browser-attach" value:@{@"text":[NSString stringWithFormat:@"%@\n%@\n%@",label,detail,field.stringValue],@"file":file}];
            self.status.stringValue=@"Added capture to the session draft.";
        }];
    }];
}

- (void)recordClip:(id)sender {
    if (self.timer) { [self finishClip];return; }
    self.frames=[NSMutableArray new];
    self.record.title=@"Stop recording";
    self.timer=[NSTimer scheduledTimerWithTimeInterval:0.33 target:self selector:@selector(frame:) userInfo:nil repeats:YES];
    [self frame:self.timer];
}
- (void)frame:(NSTimer *)timer {
    if (self.taking) return;
    self.taking=YES;
    WKSnapshotConfiguration *cfg=[WKSnapshotConfiguration new];
    cfg.snapshotWidth=@(MIN(self.web.bounds.size.width,600));
    [self.web takeSnapshotWithConfiguration:cfg completionHandler:^(NSImage *image,__unused NSError *error){
        self.taking=NO;
        if (timer!=self.timer) return;
        CGImageRef ref=[image CGImageForProposedRect:NULL context:nil hints:nil];
        if (!ref) { [self finishClip];return; }
        [self.frames addObject:(__bridge id)ref];
        self.status.stringValue=[NSString stringWithFormat:@"Recording browser · %.1f s · Stop to attach the clip",self.frames.count*0.33];
        if (self.frames.count>=45) [self finishClip];
    }];
}
- (void)finishClip {
    [self.timer invalidate]; self.timer=nil;
    self.record.title=@"Record";
    NSArray *frames=self.frames;
    self.frames=nil;
    if (!frames.count) { self.status.stringValue=@"No frames captured.";return; }
    NSString *label=self.pageLabel;
    self.status.stringValue=@"Preparing clip…";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0),^{
        NSMutableData *data=[NSMutableData data];
        CGImageDestinationRef dst=CGImageDestinationCreateWithData((__bridge CFMutableDataRef)data,CFSTR("com.compuserve.gif"),frames.count,NULL);
        if (!dst) return;
        NSDictionary *opts=@{(__bridge NSString *)kCGImagePropertyGIFDictionary:@{(__bridge NSString *)kCGImagePropertyGIFDelayTime:@0.33}};
        for (id frame in frames) CGImageDestinationAddImage(dst,(__bridge CGImageRef)frame,(__bridge CFDictionaryRef)opts);
        BOOL ok=CGImageDestinationFinalize(dst);CFRelease(dst);
        NSString *encoded=ok && data.length<=8*1024*1024 ? [data base64EncodedStringWithOptions:0]:nil;
        dispatch_async(dispatch_get_main_queue(),^{
            if (self.closed) return;
            if (!encoded) {self.status.stringValue=@"Clip too large. Try a shorter recording.";return;}
            [self emit:"browser-attach" value:@{@"text":[@"Screen recording · " stringByAppendingString:label],@"recording":@YES,@"file":encoded}];
            self.status.stringValue=@"Added the clip to the session draft.";
        });
    });
}

- (void)revoke {
    self.allowed=nil;
    self.agent.title=@"Allow agent…";
    [self emit:"browser-revoke" value:@{}];
    self.status.stringValue=@"You have control.";
}
- (void)share:(id)sender {
    if(self.allowed){[self revoke];return;}
    if(!webURL(self.web.URL)){self.status.stringValue=@"Open the page first.";return;}
    NSAlert *ask=[NSAlert new];
    ask.messageText=@"Allow this session to drive the browser?";
    ask.informativeText=[NSString stringWithFormat:@"Starting next turn the agent can inspect, screenshot, navigate, click and type on %@. Only share a trusted development site. Take control to revoke access.",self.displayURL.host];
    [ask addButtonWithTitle:@"Cancel"];[ask addButtonWithTitle:@"Allow agent"];
    NSURL *page=self.web.URL;
    [ask beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result){
        if (result!=NSAlertSecondButtonReturn || !sameOrigin(page,self.web.URL)) return;
        self.allowed=page;
        self.agent.title=@"Take control";
        self.status.stringValue=@"Connecting the agent…";
        [self emit:"browser-enable" value:@{}];
    }];
}
- (void)command:(NSDictionary *)message request:(uint64_t)request {
    if (message[@"show"]) {[self.window makeKeyAndOrderFront:nil];return;}
    if (message[@"enabled"]) {
        if (![message[@"enabled"] boolValue]) {[self revoke];return;}
        self.status.stringValue=@"Browser tools enabled for the next turn · Take control to revoke access";
        return;
    }
    void (^answer)(id)=^(id value){ interlinked_browser_event(request,"browser-result",jsonText(value)); };
    if(message[@"stopPhone"]){[self stopPhone];return;}
    if(message[@"phoneFrame"]){
        NSURL *site=self.phoneSite;
        if(!site||self.closed||!sameOrigin(site,self.web.URL)){answer(@{});return;}
        WKSnapshotConfiguration *cfg=[WKSnapshotConfiguration new];
        CGSize size=self.web.bounds.size;
        CGFloat scale=MAX(1,self.window.backingScaleFactor);
        cfg.snapshotWidth=@(MAX(1,MIN(MIN([message[@"phoneFrame"] doubleValue],size.width),1200*size.width/MAX(1,size.height))/scale));
        [self.web takeSnapshotWithConfiguration:cfg completionHandler:^(NSImage *image,__unused NSError *error){
            CGImageRef ref=[image CGImageForProposedRect:NULL context:nil hints:nil];
            if(!ref||self.closed||self.phoneSite!=site||!sameOrigin(site,self.web.URL)){answer(@{});return;}
            NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithCGImage:ref];
            NSData *data=[rep representationUsingType:NSBitmapImageFileTypeJPEG properties:@{NSImageCompressionFactor:@0.76}];
            answer(@{@"jpeg":[data base64EncodedStringWithOptions:0]?:@"",@"width":@(MAX(1,lround(size.width))),@"height":@(MAX(1,lround(size.height)))});
        }];
        return;
    }
    if (!self.allowed || !sameOrigin(self.allowed,self.web.URL) || self.closed) {answer(@{@"error":@"Browser access revoked"});return;}
    NSString *name=message[@"name"];
    NSDictionary *args=message[@"arguments"];
    if ([name isEqual:@"preview_navigate"]) {
        NSURL *url=[self resolve:args[@"url"]];
        if (!sameOrigin(self.allowed,url)) {answer(@{@"error":@"Navigation is limited to the approved origin"});return;}
        [self.web loadRequest:[NSURLRequest requestWithURL:url]];
        answer(@{@"loading":@YES});return;
    }
    if (self.web.loading) {answer(@{@"error":@"Page is loading. Try again shortly."});return;}
    if ([name isEqual:@"preview_screenshot"]) {
        [self.web takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *image,__unused NSError *error){
            NSString *file=png(image);
            answer(file && file.length<11000000 && sameOrigin(self.allowed,self.web.URL)?@{@"png":file}:@{@"error":@"Cannot capture viewport"});
        }];
        return;
    }
    [self.web callAsyncJavaScript:@"return window.ilPerform(name,params)" arguments:@{@"name":name,@"params":args}
        inFrame:nil inContentWorld:self.world completionHandler:^(id value,__unused NSError *error){
        answer(value && sameOrigin(self.allowed,self.web.URL)?value:@{@"error":@"Browser action failed"});
    }];
}
- (void)windowWillClose:(NSNotification *)note {
    self.closed=YES; [self.timer invalidate];self.timer=nil;
    [self.web stopLoading];
    [self.web.configuration.userContentController removeScriptMessageHandlerForName:@"selection" contentWorld:self.world];
    self.web.navigationDelegate=nil; self.web.UIDelegate=nil;
    [self emit:"browser-close" value:@{}];
    [tabs removeObjectForKey:@(self.token)];
}
@end

void interlinked_browser_open(uint64_t token,const char *location,const char *script) {
    NSString *source=@(script);
    NSDictionary *spec=[NSJSONSerialization JSONObjectWithData:[@(location) dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
    dispatch_async(dispatch_get_main_queue(),^{
        if (!tabs) tabs=[NSMutableDictionary new];
        ILBrowser *tab=[ILBrowser new];tab.token=token;tabs[@(token)]=tab;
        [tab open:spec script:source];
    });
}
void interlinked_browser_command(uint64_t token,uint64_t request,const char *value) {
    NSDictionary *command=[NSJSONSerialization JSONObjectWithData:[@(value) dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
    dispatch_async(dispatch_get_main_queue(),^{
        [tabs[@(token)] command:command request:request];
    });
}
