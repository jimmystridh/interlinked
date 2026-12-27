// Run from crates/interlinked. See docs/interactive-tools.md.
#import "../preview.m"

static unsigned calls;
void interlinked_browser_event(uint64_t token,const char *event,NSString *message){
    if(!strcmp(event,"mcp-tool")){
        assert(token==17);
        assert([message containsString:@"fixture"]);
        calls++;
        interlinked_app_result(token,calls==1?"{\"content\":[{\"type\":\"text\",\"text\":\"approved\"}]}":NULL);
    }
}
static int check(BOOL connected) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        InterlinkedPreview *demo = [InterlinkedPreview new];
        WKWebView *view = demo.view;
        if(connected){
            previews=[NSMutableSet setWithObject:demo];
            demo.token=17;
            [view.configuration.userContentController addScriptMessageHandlerWithReply:demo contentWorld:WKContentWorld.pageWorld name:@"ilTool"];
        }
        NSString *page = [NSString stringWithContentsOfFile:@"src/visual/preview.html"
            encoding:NSUTF8StringEncoding error:nil];
        NSString *probe = @"<button>View</button><script>"
            "let input=false, result=false, isolated=false, blocked=false;"
            "function finish(){if(input && result && isolated && blocked)parent.postMessage('pass','*')}"
            "function send(data){parent.postMessage({jsonrpc:'2.0',...data},'*')}"
            "try {parent.document.title='fail'}catch(e){isolated=window.origin==='null' && typeof RTCPeerConnection==='undefined'}"
            "fetch('data:text/plain,no').catch(()=>{blocked=true;finish()});"
            "addEventListener('message',e=>{const m=e.data;"
            "if(m.id===1 && m.result.protocolVersion==='2026-01-26') send({method:'ui/notifications/initialized'});"
            "if(m.method==='ui/notifications/tool-input') input=m.params.arguments.x===42;"
            "if(m.method==='ui/notifications/tool-result' && m.params.structuredContent.total===10) send({id:2,method:'tools/call',params:{name:'fixture',arguments:{}}});"
            "if(m.id===2 && m.error) {result=m.error.code===-32601;finish()}"
            "if(m.id===2 && m.result?.content?.[0]?.text==='approved') send({id:3,method:'tools/call',params:{name:'fixture',arguments:{}}});"
            "if(m.id===3){result=m.error.code===-32000;finish()}});"
            "send({id:1,method:'ui/initialize'});"
            "</script>";
        NSDictionary *data = @{@"theme":@"dark",@"html":probe,@"app":@{
            @"arguments":@{@"x":@42},@"result":@{@"structuredContent":@{@"total":@10}}}};
        NSData *bytes = [NSJSONSerialization dataWithJSONObject:data options:0 error:nil];
        page = [page stringByReplacingOccurrencesOfString:@"__PAYLOAD__"
            withString:[bytes base64EncodedStringWithOptions:0]];
        page = [page stringByReplacingOccurrencesOfString:@"document.body.appendChild(frame);"
            withString:@"addEventListener('message',e=>{if(e.data==='pass')document.title='pass'}); document.body.appendChild(frame);"];
        page=[page stringByReplacingOccurrencesOfString:@"__TOOLS__" withString:connected?@"window.webkit?.messageHandlers?.ilTool":@"null"];
        if (!page) return 2;
        [view loadHTMLString:page baseURL:nil];
        NSDate *timeout = [NSDate dateWithTimeIntervalSinceNow:8];
        __block BOOL done = NO;
        while (!done && timeout.timeIntervalSinceNow > 0) {
            [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.1]];
            [view evaluateJavaScript:@"document.title" completionHandler:^(id title, NSError *error){
                if ([title isEqual:@"pass"]) done = YES;
            }];
        }
        printf("WebKit frame %d, MCP handshake and sandbox %d\n",demo.frameLoaded,done);
        [demo windowWillClose:nil];
        return done ? 0 : 1;
    }
}

int main(void){
    if(check(NO)||calls!=0)return 1;
    return check(YES)||calls!=2;
}
