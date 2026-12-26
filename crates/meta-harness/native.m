#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#import <UserNotifications/UserNotifications.h>

typedef void (*MHEvent)(uint64_t, const char *, const char *);
static MHEvent deliver;
static BOOL bundled(void) {
    return [NSBundle.mainBundle.bundleIdentifier isEqualToString:@"dev.meta-harness.desktop"];
}
static void emit(uint64_t id, const char *event, NSString *message) {
    deliver(id, event, message.UTF8String ?: "");
}

@interface MHNotifications : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation MHNotifications
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    done(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))done {
    if ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
        NSDictionary *info = response.notification.request.content.userInfo;
        emit([info[@"profile"] unsignedLongLongValue], "open", info[@"session"]);
    }
    done();
}
@end

void mh_setup(MHEvent callback) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        deliver = callback;
        if (bundled()) {
            static MHNotifications *delegate;
            delegate = [MHNotifications new];
            UNUserNotificationCenter.currentNotificationCenter.delegate = delegate;
        }
    });
}

void mh_authorize(uint64_t profile) {
    if (!bundled()) {
        emit(profile,"denied",@"Launch Meta Harness.app to enable notifications.");
        return;
    }
    [UNUserNotificationCenter.currentNotificationCenter
        requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
        completionHandler:^(BOOL granted, NSError *error) {
            if (granted) emit(profile,"authorized",nil);
            else emit(profile,"denied",error.localizedDescription ?: @"Allow Meta Harness in System Settings → Notifications.");
        }];
}

void mh_notify(uint64_t profile, const char *session, const char *title, const char *body) {
    if (!bundled()) return;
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
    stopEngine();
    [recognition cancel];
    recognition = nil;
    request = nil;
    recognizer = nil;
    partial = nil;
    emit(token, event, text);
}

void mh_stop_voice(uint64_t token, bool cancel) {
    if (recording != token) return;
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
        if (token == recording) mh_stop_voice(token,false);
    });
}

void mh_dictate(uint64_t token) {
    if (!bundled()) {
        emit(token,"voiceError",@"Launch Meta Harness.app to use dictation.");
        return;
    }
    [speaker stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    recording = token;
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

void mh_speak(const char *text) {
    if (!speaker && (!text || !*text)) return;
    if (!speaker) speaker = [AVSpeechSynthesizer new];
    [speaker stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    if (text && *text) [speaker speakUtterance:[AVSpeechUtterance speechUtteranceWithString:@(text)]];
}
