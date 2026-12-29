#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#import <UserNotifications/UserNotifications.h>
#import <fcntl.h>
#import <unistd.h>
#import <errno.h>

typedef void (*InterlinkedEvent)(uint64_t, const char *, const char *);
static InterlinkedEvent deliver;
static BOOL bundled(void) {
    NSString *identifier = NSBundle.mainBundle.bundleIdentifier;
    return [identifier isEqualToString:@"dev.interlinked.desktop"] ||
           [identifier hasPrefix:@"dev.interlinked.desktop."];
}
static void emit(uint64_t id, const char *event, NSString *message) {
    deliver(id, event, message.UTF8String ?: "");
}

void interlinked_menu_event(uint64_t tag) { if (deliver) emit(tag, "menu", nil); }

void interlinked_browser_event(uint64_t id, const char *event, NSString *message) { if (deliver) emit(id,event,message); }

@interface InterlinkedNotifications : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation InterlinkedNotifications
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    // Interlinked may have become active between scheduling and delivery.
    done(UNNotificationPresentationOptionNone);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))done {
    if ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
        [NSApp activateIgnoringOtherApps:YES];
        for (NSWindow *window in NSApp.windows) {
            if (window.canBecomeMainWindow) { [window deminiaturize:nil]; [window makeKeyAndOrderFront:nil]; break; }
        }
        NSDictionary *info = response.notification.request.content.userInfo;
        emit([info[@"profile"] unsignedLongLongValue], "open", info[@"session"]);
    }
    done();
}
@end

static NSString *talkKey;
static NSInteger heldKey=-1;
static void releaseKey(void){
    if(heldKey>=0){heldKey=-1;emit(0,"talk-stop",nil);}
}
void interlinked_voice_key(const char *key){talkKey=@(key);}
void interlinked_setup(InterlinkedEvent callback) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        deliver = callback;
        if (bundled()) {
            [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown|NSEventMaskKeyUp handler:^NSEvent *(NSEvent *event){
                if (event.type==NSEventTypeKeyUp && heldKey==event.keyCode) {releaseKey();return nil;}
                NSEventModifierFlags mods=event.modifierFlags&(NSEventModifierFlagOption|NSEventModifierFlagControl|NSEventModifierFlagShift|NSEventModifierFlagCommand);
                if (event.type==NSEventTypeKeyDown && talkKey.length && mods==(NSEventModifierFlagOption|NSEventModifierFlagControl)
                    && [event.charactersIgnoringModifiers.lowercaseString isEqualToString:talkKey]){
                    if (!event.isARepeat && heldKey<0) {heldKey=event.keyCode;emit(0,"talk-start",nil);}
                    return nil;
                }
                return event;
            }];
            [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidResignActiveNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(__unused NSNotification *n){releaseKey();}];
            [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidBecomeActiveNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(__unused NSNotification *n){
                emit(0, "mac-active", nil);
            }];
            static InterlinkedNotifications *delegate;
            delegate = [InterlinkedNotifications new];
            UNUserNotificationCenter.currentNotificationCenter.delegate = delegate;
        }
    });
}

// macOS exposes no general Full Disk Access query. Never read the preferences.
int interlinked_disk_probe(void) {
    int fd = open("/Library/Preferences/com.apple.TimeMachine.plist",
                  O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return errno == EPERM ? 0 : -1;
    close(fd);
    return 1;
}

bool interlinked_folder_access(void) {
    return [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:(NSOperatingSystemVersion){27, 3, 0}];
}

bool interlinked_open_privacy(void) {
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    NSString *pane = @"x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension";
    if (!interlinked_folder_access()) pane = [pane stringByAppendingString:@"?Privacy_AllFiles"];
    if ([workspace openURL:[NSURL URLWithString:pane]]) return true;
    NSURL *app = [workspace URLForApplicationWithBundleIdentifier:@"com.apple.systempreferences"];
    return app && [workspace openURL:app];
}

void interlinked_show_bundle(void) {
    if (bundled()) [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[NSBundle.mainBundle.bundleURL]];
}

void interlinked_choose_project(uint64_t token, const char *path) {
    NSURL *project = [NSURL fileURLWithPath:@(path) isDirectory:YES];
    NSOpenPanel *panel = NSOpenPanel.openPanel;
    panel.canChooseFiles = NO;
    panel.canChooseDirectories = YES;
    panel.canCreateDirectories = NO;
    panel.directoryURL = project;
    panel.prompt = @"Choose Folder";
    panel.message = [NSString stringWithFormat:@"Choose %@ to check access. The session will stay in this folder.", project.path];
    [panel beginWithCompletionHandler:^(NSModalResponse result) {
        if (result == NSModalResponseOK) emit(token, "project-chosen", panel.URL.path);
    }];
}

void interlinked_authorize(uint64_t profile) {
    if (!bundled()) {
        emit(profile,"denied",@"Launch Interlinked.app to enable notifications.");
        return;
    }
    [UNUserNotificationCenter.currentNotificationCenter
        requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
        completionHandler:^(BOOL granted, NSError *error) {
            if (granted) emit(profile,"authorized",nil);
            else emit(profile,"denied",error.localizedDescription ?: @"Allow Interlinked in System Settings → Notifications.");
        }];
}

void interlinked_notify(uint64_t profile, const char *session, const char *title, const char *body) {
    if (!bundled() || NSApp.isActive) return;
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = @(title);
    content.body = @(body);
    content.sound = UNNotificationSound.defaultSound;
    content.userInfo = @{@"profile":@(profile), @"session":@(session)};
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString
                                                                          content:content trigger:nil];
    [UNUserNotificationCenter.currentNotificationCenter addNotificationRequest:request
        withCompletionHandler:^(NSError *error) {
            if (error) emit(profile,"denied",error.localizedDescription);
        }];
}

static AVAudioEngine *engine;
static SFSpeechRecognizer *recognizer;
static SFSpeechAudioBufferRecognitionRequest *request;
static SFSpeechRecognitionTask *recognition;
static uint64_t recording;
static NSString *partial;
static NSArray<NSString *> *vocabulary;
static AVAudioRecorder *wav;
static AVSpeechSynthesizer *speaker;

static void stopEngine(void) {
    if (!engine) return;
    [engine stop];
    [engine.inputNode removeTapOnBus:0];
    engine = nil;
    [request endAudio];
}

static void finish(uint64_t token, const char *event, NSString *text) {
    if (recording != token) return;
    recording = 0;
    [wav stop]; wav=nil;
    stopEngine();
    [recognition cancel];
    recognition = nil;
    request = nil;
    recognizer = nil;
    partial = nil;
    emit(token, event, text);
}

void interlinked_stop_voice(uint64_t token, bool cancel) {
    if (recording != token) return;
    if (wav) {
        finish(token,cancel?"cancelled":"whisper",nil);
        return;
    }
    if (cancel || !recognition) {
        finish(token,"cancelled",nil);
        return;
    }
    stopEngine();
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        if (recording == token) finish(token,"dictated",partial);
    });
}

static void startEngine(uint64_t token) {
    recognizer = [[SFSpeechRecognizer alloc] initWithLocale:NSLocale.currentLocale];
    if (!recognizer.available) {
        finish(token,"voiceError",@"Speech recognition is unavailable for the current locale.");
        return;
    }
    AVAudioEngine *audio = [AVAudioEngine new];
    AVAudioInputNode *input = audio.inputNode;
    AVAudioFormat *format = [input outputFormatForBus:0];
    if (!format.channelCount || !format.sampleRate) {
        finish(token,"voiceError",@"No microphone available.");
        return;
    }
    SFSpeechAudioBufferRecognitionRequest *buffers = [SFSpeechAudioBufferRecognitionRequest new];
    request = buffers;
    buffers.contextualStrings=vocabulary;
    buffers.shouldReportPartialResults = YES;
    buffers.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition;
    recognition = [recognizer recognitionTaskWithRequest:buffers
        resultHandler:^(SFSpeechRecognitionResult *result, NSError *error) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (token != recording) return;
                if (result) partial = result.bestTranscription.formattedString;
                if (result.final || (error && !engine && partial.length)) finish(token,"dictated",partial);
                else if (error) finish(token,"voiceError",error.localizedDescription);
                else emit(token,"partial",partial);
            });
        }];
    @try {
        [input installTapOnBus:0 bufferSize:1024 format:format
            block:^(AVAudioPCMBuffer *buffer, AVAudioTime *time) {
                (void)time;
                [buffers appendAudioPCMBuffer:buffer];
            }];
    } @catch (NSException *exception) {
        finish(token,"voiceError",@"Cannot start the microphone. Check the current input device.");
        return;
    }
    engine = audio;
    [audio prepare];
    NSError *error = nil;
    if (![audio startAndReturnError:&error]) {
        finish(token,"voiceError",error.localizedDescription);
        return;
    }
    emit(token,"listening",nil);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        if (token == recording) interlinked_stop_voice(token,false);
    });
}

void interlinked_dictate(uint64_t token,const char *words,const char *file) {
    if (!bundled()) {
        emit(token,"voiceError",@"Launch Interlinked.app to use dictation.");
        return;
    }
    [speaker stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    recording = token;
    vocabulary=[@(words) componentsSeparatedByString:@","];
    NSString *path=@(file);
    if(path.length){
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed){
            dispatch_async(dispatch_get_main_queue(),^{
                if(recording!=token)return;
                if(!allowed){finish(token,"voiceError",@"Allow microphone access in System Settings.");return;}
                NSDictionary *options=@{AVFormatIDKey:@(kAudioFormatLinearPCM), AVSampleRateKey:@16000,AVNumberOfChannelsKey:@1,AVLinearPCMBitDepthKey:@16,AVLinearPCMIsFloatKey:@NO,AVLinearPCMIsBigEndianKey:@NO};
                wav=[[AVAudioRecorder alloc] initWithURL:[NSURL fileURLWithPath:path] settings:options error:nil];
                if(![wav record]){finish(token,"voiceError",@"Could not record the microphone.");return;}
                emit(token,"listening",nil);
                dispatch_after(dispatch_time(DISPATCH_TIME_NOW,60*NSEC_PER_SEC),dispatch_get_main_queue(),^{
                    if(token==recording)interlinked_stop_voice(token,false);
                });
            });
        }];
        return;
    }
    [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus status) {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (token != recording) return;
            if (status != SFSpeechRecognizerAuthorizationStatusAuthorized) {
                finish(token,"voiceError",@"Allow Speech Recognition in System Settings → Privacy & Security.");
                return;
            }
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
                dispatch_async(dispatch_get_main_queue(), ^{
                    if (token != recording) return;
                    if (allowed) startEngine(token);
                    else finish(token,"voiceError",@"Allow Microphone in System Settings → Privacy & Security.");
                });
            }];
        });
    }];
}

void interlinked_speak(const char *text) {
    if (!speaker && (!text || !*text)) return;
    if (!speaker) speaker = [AVSpeechSynthesizer new];
    [speaker stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    if (text && *text) [speaker speakUtterance:[AVSpeechUtterance speechUtteranceWithString:@(text)]];
}

#import <Security/Security.h>

// Keep the Keychain service stable across the app rename.
static NSDictionary *jiraItem(NSString *account) {
    return @{(__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
             (__bridge id)kSecAttrService: @"dev.meta-harness.desktop.jira",
             (__bridge id)kSecAttrAccount: account};
}

void interlinked_jira_save(uint64_t profile, const char *account) {
    NSString *name = @(account);
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow *window = NSApp.keyWindow;
        if (!window) {
            emit(profile, "jiraError", @"Bring the app to the front to set the API token.");
            return;
        }
        NSAlert *prompt = [NSAlert new];
        prompt.messageText = @"Store Jira Cloud API token";
        prompt.informativeText = [NSString stringWithFormat:@"Save an unscoped API token for %@ in your Mac’s Keychain. This replaces any previous token for this account in this profile.", name];
        NSSecureTextField *field = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0, 0, 320, 26)];
        prompt.accessoryView = field;
        [prompt addButtonWithTitle:@"Save token"];
        [prompt addButtonWithTitle:@"Cancel"];
        prompt.window.initialFirstResponder = field;
        [prompt beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
            NSString *token = [field.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
            field.stringValue = @"";
            if (result != NSAlertFirstButtonReturn || !token.length) {
                emit(profile, "jiraError", @"Token not saved.");
                return;
            }
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
                NSDictionary *query = jiraItem(name);
                NSDictionary *value = @{(__bridge id)kSecValueData:[token dataUsingEncoding:NSUTF8StringEncoding]};
                NSMutableDictionary *item = [query mutableCopy];
                [item addEntriesFromDictionary:value];
                OSStatus status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
                if (status == errSecDuplicateItem) {
                    status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)value);
                }
                if (status == errSecSuccess) emit(profile, "jiraSaved", nil);
                else emit(profile, "jiraError", @"Keychain could not save the Jira token.");
            });
        }];
    });
}

char *interlinked_jira_token(const char *account) {
    @autoreleasepool {
        NSMutableDictionary *query = [jiraItem(@(account)) mutableCopy];
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef value = NULL;
        if (SecItemCopyMatching((__bridge CFDictionaryRef)query, &value) != errSecSuccess) return NULL;
        NSData *data = CFBridgingRelease(value);
        NSString *token = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
        return token.length ? strdup(token.UTF8String) : NULL;
    }
}

void interlinked_jira_release(char *token) {
    free(token);
}

bool interlinked_jira_forget(const char *account) {
    @autoreleasepool {
        OSStatus status = SecItemDelete((__bridge CFDictionaryRef)jiraItem(@(account)));
        return status == errSecSuccess || status == errSecItemNotFound;
    }
}
