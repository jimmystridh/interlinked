#import "../browser.m"
static NSDictionary *reply;
static NSString *external;
static BOOL recorded=NO, picked=NO, marked=NO;
void interlinked_browser_event(uint64_t id,const char *event,NSString *message){
    NSDictionary *r=[NSJSONSerialization JSONObjectWithData:[message dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
    if(!strcmp(event,"browser-result"))reply=r;
    if(!strcmp(event,"browser-external"))external=r[@"url"];
    if(!strcmp(event,"browser-attach") && [r[@"file"] hasPrefix:@"iVBOR"]){
        if([r[@"text"] containsString:@"#field"])picked=YES;
        else if([r[@"text"] containsString:@"region"])marked=YES;
    }
    if(!strcmp(event,"browser-attach") && [r[@"recording"] boolValue] && [r[@"file"] hasPrefix:@"R0lG"])recorded=YES;
}
static void waitUntil(BOOL(^done)(void)){
    NSDate *deadline=[NSDate dateWithTimeIntervalSinceNow:15];
    while(!done() && deadline.timeIntervalSinceNow>0)[NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.05]];
    if(!done()){fprintf(stderr,"Timeout\n");exit(2);}
}
static NSDictionary *call(NSString *action,NSDictionary *args){
    reply=nil;
    [tabs[@1] command:@{@"name":action,@"arguments":args} request:99];
    waitUntil(^BOOL{return reply!=nil;});
    return reply;
}
static void clickLink(ILBrowser *tab, NSEventModifierFlags mods){
    NSPoint location=[tab.web convertPoint:NSMakePoint(45,tab.web.isFlipped?20:tab.web.bounds.size.height-20) toView:nil];
    NSView *target=[tab.window.contentView hitTest:location];
    for(NSNumber *kind in @[@(NSEventTypeLeftMouseDown),@(NSEventTypeLeftMouseUp)]){
        NSEvent *event=[NSEvent mouseEventWithType:kind.integerValue location:location modifierFlags:mods
            timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:tab.window.windowNumber
            context:nil eventNumber:1 clickCount:1 pressure:1];
        if(event.type==NSEventTypeLeftMouseDown)[target mouseDown:event];
        else [target mouseUp:event];
    }
}
int main(int argc,char **argv){
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSString *script=[NSString stringWithContentsOfFile:@(argv[1]) encoding:NSUTF8StringEncoding error:nil];
        NSString *url=@(argv[2]);
        interlinked_browser_open(1,jsonText(@{@"url":url,@"original":url}).UTF8String,script.UTF8String);
        waitUntil(^BOOL{return tabs[@1].web.URL && !tabs[@1].web.loading;});
        ILBrowser *w=tabs[@1];
        assert(call(@"preview_snapshot",@{})[@"error"]);
        [w.viewport selectItemAtIndex:1];[w resizePage:nil];
        [w.window.contentView layoutSubtreeIfNeeded];
        assert(w.web.bounds.size.width==390);
        [w zoomIn:nil];assert(w.web.pageZoom>1);[w resetZoom:nil];
        w.phoneSite=w.web.URL;
        [w command:@{@"phoneFrame":@390} request:99];
        waitUntil(^BOOL{return [reply[@"jpeg"] hasPrefix:@"/9j/"];});
        assert([reply[@"width"] integerValue]==390);
        [w stopPhone];reply=nil;
        [w command:@{@"phoneFrame":@390} request:99];
        assert(reply&&!reply[@"jpeg"]);
        [w.viewport selectItemAtIndex:0];[w resizePage:nil];
        w.allowed=w.web.URL;
        assert([call(@"preview_snapshot",@{})[@"elements"] count]==2);
        assert([call(@"preview_type",@{@"selector":@"#field",@"text":@"hello"})[@"ok"] boolValue]);
        assert([call(@"preview_click",@{@"selector":@"button"})[@"ok"] boolValue]);

        assert([call(@"preview_snapshot",@{})[@"text"] containsString:@"hello"]);
        assert([call(@"preview_screenshot",@{})[@"png"] hasPrefix:@"iVBOR"]);
        assert(call(@"preview_navigate",@{@"url":@"https://invalid.example/"})[@"error"]);
        for(NSString *mode in @[@"pick",@"mark"]){
            [w.web callAsyncJavaScript:@"window.ilMode(mode); const field=document.querySelector('#field'); for(const type of ['pointerdown','pointermove','pointerup']){const xy=type==='pointerdown'?10:50; field.dispatchEvent(new PointerEvent(type,{bubbles:true,clientX:xy,clientY:xy}));}" arguments:@{@"mode":mode} inFrame:nil inContentWorld:w.world completionHandler:nil];
            waitUntil(^BOOL{return w.window.attachedSheet!=nil;});
            [w.window endSheet:w.window.attachedSheet returnCode:NSAlertFirstButtonReturn];
            waitUntil(^BOOL{return [mode isEqualToString:@"pick"]?picked:marked;});
        }
        [w recordClip:nil];
        waitUntil(^BOOL{return w.frames.count>=3;});
        [w finishClip];waitUntil(^BOOL{return recorded;});
        [w revoke];assert(call(@"preview_snapshot",@{})[@"error"]);
        __block BOOL ready=NO;
        [w.web evaluateJavaScript:@"document.body.innerHTML='<a href=\"#section\" style=\"position:fixed;inset:0\">Next</a>'"
              completionHandler:^(id value,NSError *error){assert(!error);ready=YES;}];
        waitUntil(^BOOL{return ready;});
        clickLink(w,NSEventModifierFlagCommand);
        waitUntil(^BOOL{return external!=nil;});
        assert([external isEqual:[url stringByAppendingString:@"#section"]]);
        assert([w.web.URL.absoluteString isEqual:url]);
        external=nil;
        clickLink(w,0);
        waitUntil(^BOOL{return [w.web.URL.fragment isEqual:@"section"];});
        assert(!external);
        ready=NO;
        [w.web evaluateJavaScript:@"const link=document.querySelector('a'); link.href='#synthetic'; link.dispatchEvent(new MouseEvent('click',{metaKey:true,bubbles:true}))"
              completionHandler:^(id value,NSError *error){assert(!error);ready=YES;}];
        waitUntil(^BOOL{return ready && (external!=nil || [w.web.URL.fragment isEqual:@"synthetic"]);});
        assert(!external);
        [w.window close];assert(tabs.count==0);
        puts("WebKit load, snapshot, click, type, screenshot, element and region annotation, animated GIF, origin restriction, revocation and Command-click passed");
    }
}
