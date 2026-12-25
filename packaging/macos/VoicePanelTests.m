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

static void chooseModel(FDPanelFixture *panel, NSString *modelID, BOOL priority) {
    for (NSMenuItem *item in panel.model.itemArray) {
        NSDictionary *profile = item.representedObject;
        if ([profile[@"id"] isEqual:modelID] && [profile[@"priority"] boolValue] == priority) {
            [panel.model selectItem:item];
            [panel modelChanged];
            return;
        }
    }
    abort();
}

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
    assert([first[@"mode"] isEqual:@"step_confirm"]);
    if ([first[@"text_only"] boolValue]) {
        assert(!first[@"transcription_model"]);
        assert([first[@"priority"] boolValue]);
        assert([(@[@"openai/gpt-6.1-terra", @"openai/gpt-6-luna", @"openai/gpt-5.6-luna"]) containsObject:first[@"model"]]);
    } else {
        assert([first[@"transcription_model"] isEqual:@"qwen/qwen-audio-3.1-asr-flash"]);
        assert(![first[@"priority"] boolValue] && [first[@"model"] isEqual:@"openai/gpt-6.1-terra"]);
    }
    assert(![NSProcessInfo.processInfo.environment.allValues containsObject:fakeKey]);
    if ([first[@"text_only"] boolValue]) {
        respond("{\"type\":\"state\",\"state\":\"ready\",\"mode\":\"step_confirm\"}");
        respond("{\"type\":\"spend\",\"reported_router_microrub\":715123}");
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
    [NSUserDefaults.standardUserDefaults setObject:@"retired-model" forKey:@"voiceTranscription"];
    FDPanelFixture *panel = [[FDPanelFixture alloc] initWithFrame:window.contentView.bounds];
    assert([problemText(@"no_display") containsString:@"Включите дисплей"]);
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
    assert([panel.provider isEqual:@"RouterAI"] && !panel.transcription.hidden && panel.fixedTranscription.hidden);
    assert([panel.transcription.selectedItem.representedObject isEqual:@"openai/gpt-4o-mini-transcribe"]);
    assert(panel.transcription.numberOfItems == 3);
    assert([[panel.transcription itemAtIndex:1].representedObject isEqual:@"openai/gpt-4o-transcribe"]);
    for (NSMenuItem *choice in panel.transcription.itemArray) {
        assert([choice.title sizeWithAttributes:@{NSFontAttributeName:panel.transcription.font}].width < panel.transcription.frame.size.width - 26);
    }
    [panel.transcription selectItemAtIndex:2];
    assert(panel.remember.state == NSControlStateValueOff);
    __block void (^pending)(NSString *);
    panel.prepare = ^(void (^done)(NSString *)) { pending = done; };
    [panel start];
    assert(!panel.active && !pending && [panel.detail.stringValue containsString:@"ключ"]);
    panel.key.stringValue = fakeKey;
    panel.remember.state = NSControlStateValueOn;
    assert(panel.model.numberOfItems == 15);
    for (NSMenuItem *item in panel.model.itemArray) {
        NSDictionary *profile = item.representedObject;
        if (![profile[@"provider"] isEqual:@"RouterAI"]) continue;
        [panel.model selectItem:item];
        [panel modelChanged];
        assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"RouterAI"]);
        assert(!panel.startText.hidden && panel.remember.state == NSControlStateValueOn);
        assert([panel.model.title sizeWithAttributes:@{NSFontAttributeName:panel.model.font}].width < panel.model.frame.size.width - 26);
        assert([panel.descriptionLabel.stringValue containsString:@"дороже"] == [profile[@"priority"] boolValue]);
    }
    chooseModel(panel, @"gpt-6.1-terra", NO);
    assert(panel.transcription.hidden && !panel.fixedTranscription.hidden);
    assert([panel.fixedTranscription.stringValue isEqual:@"GPT-4o mini Transcribe"]);
    assert(!panel.key.stringValue.length && [panel.provider isEqual:@"OpenAI"]);
    assert([panel.model.selectedItem.representedObject[@"id"] isEqual:@"gpt-6.1-terra"]);
    assert([keyPage(panel.provider).host isEqual:@"platform.openai.com"]);
    assert(panel.remember.state == NSControlStateValueOff);
    panel.key.stringValue = fakeKey;
    chooseModel(panel, @"gpt-realtime-2.1", NO);
    assert(panel.transcription.hidden && [panel.fixedTranscription.stringValue containsString:@"сама модель"]);
    assert([panel.key.stringValue isEqual:fakeKey] && [panel.provider isEqual:@"OpenAI"]);
    chooseModel(panel, @"gemini-4-live", NO);
    assert(panel.transcription.hidden && !panel.fixedTranscription.hidden);
    assert(!panel.key.stringValue.length && [panel.privacy.stringValue containsString:@"Google"]);
    panel.key.stringValue = fakeKey;
    chooseModel(panel, @"openai/gpt-6.1-terra", NO);
    assert(!panel.transcription.hidden && panel.transcription.indexOfSelectedItem == 2);
    assert(!panel.key.stringValue.length && [panel.provider isEqual:@"RouterAI"]);
    [panel.mode selectItemAtIndex:1];
    panel.key.stringValue = fakeKey;
    [panel start];
    assert(panel.active && pending && !panel.process);
    assert(!panel.stopButton.hidden && panel.stopButton.enabled);
    [panel.stopButton performClick:nil];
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
    for (NSString *step in @[@"click", @"inspect", @"wait", @"inspect"]) {
        [panel receive:@{@"type":@"action", @"name":step}];
    }
    [panel receive:@{@"type":@"text", @"text":@"Заказ отмечен "}];
    [panel receive:@{@"type":@"text", @"text":@"как собранный."}];
    [panel receive:@{@"type":@"outcome", @"outcome":@"completed", @"acted":@YES, @"answered":@YES}];
    assert([panel.history.string containsString:@"Шаги   щелчок → осмотр → ожидание → осмотр\n\nМодель   Заказ отмечен как собранный."]);
    [panel receive:@{@"type":@"action", @"name":@"text", @"text":fakeKey}];
    [panel receive:@{@"type":@"action", @"name":fakeKey}];
    assert([panel.history.string hasSuffix:@"Шаги   ввод текста"] && ![panel.history.string containsString:fakeKey]);
    [panel clearHistory];
    [panel receive:@{@"type":@"action", @"name":@"sequence"}];
    assert([panel.history.string isEqual:@"Шаги   серия действий"]);
    [panel receive:@{@"type":@"outcome", @"outcome":@"completed", @"acted":@YES, @"answered":@YES}];
    [panel receive:@{@"type":@"action", @"name":@"wait"}];
    assert([panel.history.string hasSuffix:@"\n\nШаги   ожидание"]);
    assert(panel.spend.hidden);
    [panel receive:@{@"type":@"spend",@"reported_router_microrub":@88}];
    assert(!panel.spend.hidden && [panel.spend.stringValue containsString:@"< 0,01 ₽"]);
    [panel receive:@{@"type":@"spend",@"reported_router_microrub":@356313}];
    [panel receive:@{@"type":@"spend",@"reported_router_microrub":@77}];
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
    assert(again.transcription.indexOfSelectedItem == 2);
    assert(!again.key.stringValue.length && [again.key.placeholderAttributedString.string containsString:@"сохранён"]);
    again.prepare = ^(void (^done)(NSString *)) { done(nil); };
    [again start];
    waitUntil(^BOOL{ return again.command.enabled; });
    [again close];
    waitUntil(^BOOL{ return !again.active; });
    [again.transcription selectItemAtIndex:1];
    for (NSString *modelID in @[@"openai/gpt-6.1-terra", @"openai/gpt-6-luna", @"openai/gpt-5.6-luna"]) {
        chooseModel(again, modelID, YES);
        [again startTyping];
        waitUntil(^BOOL{ return again.command.enabled && [again.state isEqual:@"ready"]; });
        assert(again.textOnly && again.level.hidden && !again.hasAudio);
        waitUntil(^BOOL{ return !again.spend.hidden && [again.spend.stringValue containsString:@"0,72 ₽"]; });
        assert(!again.stopButton.hidden && again.stopButton.enabled);
        [again.stopButton performClick:nil];
        waitUntil(^BOOL{ return !again.active; });
        assert([again.history.string containsString:@"0,72 ₽"] && again.spend.hidden);
        [again close];
        assert(!again.history.string.length);
        assert([again.model.selectedItem.representedObject[@"id"] isEqual:modelID]);
        assert(![again.model.selectedItem.representedObject[@"priority"] boolValue]);
    }
    assert([[NSUserDefaults.standardUserDefaults stringForKey:@"voiceTranscription"] isEqual:@"qwen/qwen-audio-3.1-asr-flash"]);
    [NSUserDefaults.standardUserDefaults removeObjectForKey:@"voiceTranscription"];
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
