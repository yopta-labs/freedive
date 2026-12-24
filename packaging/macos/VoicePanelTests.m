// Скрытое окно с тестовым дочерним процессом. Доступ к устройствам не запрашиваем.
#import "VoicePanel.m"
#import <assert.h>

static NSString *const fakeKey = @"freedive-test-value";
static BOOL storedRouterKey;

@implementation FDVoiceKeychain
+ (BOOL)hasSavedFor:(NSString *)provider {
    return storedRouterKey && [provider isEqual:@"RouterAI"];
}
+ (NSString *)loadFor:(NSString *)provider {
    assert([self hasSavedFor:provider]);
    return fakeKey;
}
+ (BOOL)save:(NSString *)key forProvider:(NSString *)provider { abort(); }
+ (BOOL)forget:(NSString *)provider { abort(); }
@end

@interface FDPanelFixture : FDVoicePanel
@end
@implementation FDPanelFixture
- (void)authorizeMicrophone { [self launch]; }
- (NSURL *)executable { return NSBundle.mainBundle.executableURL; }
@end

static NSDictionary *readFrame(void) {
    char line[16384];
    assert(fgets(line, sizeof(line), stdin));
    NSData *data = [NSData dataWithBytes:line length:strlen(line)];
    return [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
}

static void respond(const char *json) {
    puts(json);
    fflush(stdout);
}

static void studio(void) {
    NSDictionary *first = readFrame();
    assert([first[@"type"] isEqual:@"start"] && [first[@"key"] isEqual:fakeKey]);
    assert([first[@"model"] isEqual:@"openai/gpt-6.1-terra"] && [first[@"mode"] isEqual:@"step_confirm"]);
    assert(![NSProcessInfo.processInfo.environment.allValues containsObject:fakeKey]);
    if ([first[@"text_only"] boolValue]) {
        respond("{\"type\":\"state\",\"state\":\"ready\",\"mode\":\"step_confirm\"}");
    } else {
        respond("{\"type\":\"state\",\"state\":\"listening\",\"mode\":\"step_confirm\"}");
        respond("{\"type\":\"level\",\"value\":42}");
    }
    for (;;) {
        NSDictionary *request = readFrame();
        assert(!request[@"key"]);
        id action = request[@"type"];
        if ([action isEqual:@"stop"]) return;
        if ([action isEqual:@"text"]) {
            assert([request[@"text"] isEqual:@"Опиши окно"]);
            respond("{\"type\":\"state\",\"state\":\"running\"}");
            respond("{\"type\":\"text\",\"text\":\"Проверка \"}");
            respond("{\"type\":\"text\",\"text\":\"пройдена\"}");
            respond("{\"type\":\"state\",\"state\":\"listening\"}");
        } else if ([action isEqual:@"pause"]) {
            respond("{\"type\":\"state\",\"state\":\"paused\"}");
        } else if ([action isEqual:@"resume"]) {
            respond("{\"type\":\"state\",\"state\":\"listening\"}");
            respond("{\"type\":\"transcript\",\"text\":\"Голосовая команда\"}");
        } else if ([action isEqual:@"reconnect"]) {
            respond("{\"type\":\"monitor_waiting\"}");
        } else abort();
    }
}

static void waitUntil(BOOL (^condition)(void)) {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:6];
    while (!condition() && deadline.timeIntervalSinceNow > 0) {
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
    }
    assert(condition());
}

static void testPanel(void) {
    [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,624,516)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    [NSUserDefaults.standardUserDefaults removeObjectForKey:@"voiceModel"];
    FDPanelFixture *panel = [[FDPanelFixture alloc] initWithFrame:window.contentView.bounds];
    assert([normalizedKey(@" KEY_NAME=sk-fake ", @"RouterAI") isEqual:@"sk-fake"]);
    assert([normalizedKey(@"KEY_NAME=sk-fake", @"Google") isEqual:@"KEY_NAME=sk-fake"]);
    assert([normalizedKey(@"KEY_NAME=sk-fake\nEXTRA=sk-second", @"RouterAI") containsString:@"\n"]);
    [window.contentView addSubview:panel];
    assert(panel.model.indexOfSelectedItem == 0);
    assert([panel.model.selectedItem.representedObject[@"id"] isEqual:@"openai/gpt-6.1-terra"]);
    assert([keyPage(panel.provider).absoluteString isEqual:@"https://routerai.ru/settings/keys"]);
    assert([panel.privacy.stringValue containsString:@"RouterAI"]);
    assert([panel.key.placeholderAttributedString.string containsString:@"RouterAI"]);
    assert(!panel.active && !panel.command.enabled && !panel.settings.hidden);
    assert([panel.provider isEqual:@"RouterAI"] && [panel.descriptionLabel.stringValue containsString:@"Transcribe"]);
    assert(panel.remember.state == NSControlStateValueOff);
    __block void (^pending)(NSString *);
    panel.prepare = ^(void (^done)(NSString *)) { pending = done; };
    [panel start];
    assert(!panel.active && !pending && [panel.detail.stringValue containsString:@"ключ"]);
    panel.key.stringValue = fakeKey;
    [panel.model selectItemAtIndex:1];
    [panel modelChanged];
    assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"RouterAI"]);
    assert([panel.model.selectedItem.representedObject[@"id"] isEqual:@"openai/gpt-6.2-sol"]);
    [panel.model selectItemAtIndex:2];
    [panel modelChanged];
    assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"RouterAI"]);
    assert([panel.model.selectedItem.representedObject[@"id"] isEqual:@"openai/gpt-5.6-luna"]);
    [panel.model selectItemAtIndex:3];
    [panel modelChanged];
    assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"RouterAI"]);
    assert([panel.descriptionLabel.stringValue containsString:@"дороже"]);
    panel.remember.state = NSControlStateValueOn;
    NSArray *routerModels = @[@"openai/gpt-6-luna", @"anthropic/claude-haiku-5.5", @"google/gemini-3.8-flash", @"google/gemini-4-hydrogen"];
    for (NSUInteger i = 0; i < routerModels.count; ++i) {
        [panel.model selectItemAtIndex:4 + i];
        [panel modelChanged];
        assert([panel.model.selectedItem.representedObject[@"id"] isEqual:routerModels[i]]);
        assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"RouterAI"]);
        assert(!panel.startText.hidden && panel.remember.state == NSControlStateValueOn);
        assert([panel.model.title sizeWithAttributes:@{NSFontAttributeName:panel.model.font}].width < panel.model.frame.size.width - 26);
    }
    [panel.model selectItemAtIndex:8];
    [panel modelChanged];
    assert(!panel.key.stringValue.length && [panel.provider isEqual:@"OpenAI"]);
    assert([panel.model.selectedItem.representedObject[@"id"] isEqual:@"gpt-6.1-terra"]);
    assert([keyPage(panel.provider).host isEqual:@"platform.openai.com"]);
    assert(panel.remember.state == NSControlStateValueOff);
    panel.key.stringValue = fakeKey;
    [panel.model selectItemAtIndex:9];
    [panel modelChanged];
    assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"OpenAI"]);
    [panel.model selectItemAtIndex:10];
    [panel modelChanged];
    assert(!panel.key.stringValue.length && [panel.privacy.stringValue containsString:@"Google"]);
    panel.key.stringValue = fakeKey;
    [panel.model selectItemAtIndex:0];
    [panel modelChanged];
    assert(!panel.key.stringValue.length && [panel.provider isEqual:@"RouterAI"]);
    [panel.mode selectItemAtIndex:1];
    panel.key.stringValue = fakeKey;
    [panel start];
    assert(panel.active && pending && !panel.process);
    [panel stop];
    pending(nil);
    assert(!panel.active && !panel.process);
    pending = nil;
    panel.prepare = ^(void (^done)(NSString *)) { done(nil); };
    [panel start];
    waitUntil(^BOOL{ return panel.command.enabled && panel.level.doubleValue == 42; });
    assert(panel.active && panel.settings.hidden && !panel.key.stringValue.length);
    assert([panel.profile.stringValue containsString:@"С подтверждением"]);
    panel.command.stringValue = @"Опиши окно";
    [panel sendCommand];
    assert([panel.command.stringValue isEqual:@"Опиши окно"] && [panel.history.string containsString:@"Выберите приложение"]);
    [panel dispatchCommand:panel.command.stringValue];
    waitUntil(^BOOL{ return [panel.history.string containsString:@"Проверка пройдена"] && panel.command.enabled; });
    assert(![panel.history.string containsString:fakeKey]);
    [panel togglePause];
    waitUntil(^BOOL{ return [panel.state isEqual:@"paused"]; });
    assert(!panel.command.enabled && [panel.pauseButton.title isEqual:@"Продолжить"]);
    [panel togglePause];
    waitUntil(^BOOL{ return [panel.history.string containsString:@"Голосовая команда"]; });
    [panel receive:@{@"type":@"hearing"}];
    assert([panel.heading.stringValue isEqual:@"Слышу вас"]);
    [panel receive:@{@"type":@"recognizing"}];
    assert([panel.heading.stringValue isEqual:@"Распознаю речь"]);
    [panel receive:@{@"type":@"transcript",@"text":@"Спасибо"}];
    assert(![panel.heading.stringValue isEqual:@"Распознаю речь"]);
    [panel receive:@{@"type":@"state",@"state":@"running"}];
    [panel receive:@{@"type":@"action",@"name":@"scroll"}];
    [panel receive:@{@"type":@"outcome",@"outcome":@"completed",@"acted":@YES,@"answered":@NO}];
    assert([panel.history.string containsString:@"Прокрутка выполнена"]);
    assert(panel.spend.hidden);
    [panel receive:@{@"type":@"outcome",@"outcome":@"completed",@"acted":@YES,@"answered":@YES,@"reported_router_microrub":@88}];
    assert(!panel.spend.hidden && [panel.spend.stringValue containsString:@"< 0,01 ₽"]);
    [panel receive:@{@"type":@"outcome",@"outcome":@"completed",@"acted":@YES,@"answered":@YES,@"reported_router_microrub":@356313}];
    assert([panel.spend.stringValue containsString:@"0,36 ₽"]);
    assert(NSMaxX(panel.profile.frame) < NSMinX(panel.spend.frame));
    [panel receive:@{@"type":@"outcome",@"outcome":@"applied_unverified",@"acted":@YES,@"answered":@YES}];
    assert([panel.history.string containsString:@"Не все действия удалось подтвердить"]);
    [panel receive:@{@"type":@"outcome",@"outcome":@"failed",@"acted":@NO,@"answered":@YES,
                     @"failure":@{@"stage":@"desktop"}}];
    assert([panel.history.string containsString:@"Ввод заблокирован"]);
    [panel receive:@{@"type":@"state", @"state":@"paused", @"cause":@"monitor_lost"}];
    assert(panel.pauseButton.enabled && panel.stopButton.enabled && [panel.pauseButton.title isEqual:@"Подключить"]);
    [panel togglePause];
    waitUntil(^BOOL{ return panel.monitorState == FDMonitorWaiting; });
    assert(!panel.pauseButton.enabled && [panel.detail.stringValue containsString:@"мышью"]);
    [panel receive:@{@"type":@"monitor_failed"}];
    assert(panel.pauseButton.enabled && [panel.pauseButton.title isEqual:@"Подключить"]);
    [panel receive:@{@"type":@"monitor_waiting"}];
    [panel receive:@{@"type":@"monitor_restored"}];
    assert(panel.pauseButton.enabled && [panel.pauseButton.title isEqual:@"Продолжить"]);
    assert([panel.state isEqual:@"paused"] && !panel.command.enabled);
    [panel close];
    waitUntil(^BOOL{ return !panel.active; });
    assert(!panel.process && !panel.history.string.length && !panel.command.enabled && !panel.spend.stringValue.length);
    storedRouterKey = YES;
    FDPanelFixture *again = [[FDPanelFixture alloc] initWithFrame:window.contentView.bounds];
    [window.contentView addSubview:again];
    assert([again.provider isEqual:@"RouterAI"] && !again.forget.hidden);
    assert(!again.key.stringValue.length && [again.key.placeholderAttributedString.string containsString:@"сохранён"]);
    again.prepare = ^(void (^done)(NSString *)) { done(nil); };
    [again start];
    waitUntil(^BOOL{ return again.command.enabled; });
    [again close];
    waitUntil(^BOOL{ return !again.active; });
    [again.model selectItemAtIndex:3];
    [again modelChanged];
    [again startTyping];
    waitUntil(^BOOL{ return again.command.enabled && [again.state isEqual:@"ready"]; });
    assert(again.textOnly && again.level.hidden && !again.hasAudio);
    [again receive:@{@"type":@"outcome",@"outcome":@"completed",@"acted":@YES,@"answered":@YES,@"reported_router_microrub":@715123}];
    [again stop];
    waitUntil(^BOOL{ return !again.active; });
    assert([again.history.string containsString:@"0,72 ₽"] && again.spend.hidden);
    [again close];
    assert(!again.history.string.length);
    assert(again.model.indexOfSelectedItem == 0);
    [NSUserDefaults.standardUserDefaults setObject:@"gpt-6.1-terra" forKey:@"voiceModel"];
    FDPanelFixture *previous = [[FDPanelFixture alloc] initWithFrame:window.contentView.bounds];
    assert([previous.provider isEqual:@"OpenAI"] && previous.forget.hidden);
    previous.prepare = ^(void (^done)(NSString *)) { (void)done; abort(); };
    [previous start];
    assert(!previous.active && [previous.detail.stringValue containsString:@"OpenAI"]);
    assert([previous.model.selectedItem.representedObject[@"id"] isEqual:@"gpt-6.1-terra"]);
    [NSUserDefaults.standardUserDefaults removeObjectForKey:@"voiceModel"];
    [window close];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc == 2 && !strcmp(argv[1], "studio")) {
            studio();
            return 0;
        }
        testPanel();
        puts("VoicePanel OK");
    }
    return 0;
}
