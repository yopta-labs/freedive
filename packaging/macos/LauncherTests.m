// Запуск через scripts/test-macos-launcher.sh.
#define main FDApplicationMain
#import "Launcher.m"
#undef main
#import <assert.h>

// Настоящие NSApplication, NSWindow и NSWorkspace в тестах не создаются.
@interface FDControl : NSObject
@property(copy) NSString *title, *accessibilityLabel, *stringValue;
@property(getter=isEnabled) BOOL enabled;
@property(getter=isMiniaturized) BOOL miniaturized;
@property BOOL shown;
@end
@implementation FDControl
- (id)attachedSheet { return nil; }
- (void)makeKeyAndOrderFront:(id)sender { self.shown = YES; }
- (void)deminiaturize:(id)sender { self.miniaturized = NO; }
@end

@interface FDStub : FDLauncher
@property int statusCode, bridgeCode, checks;
@property int permissionChecks, permissionSheets, startConfirmations, stops;
@property FDPermission missing, shownPermissions;
@property BOOL beforeStart;
@property(strong) id statusReply, bridgeReply, latencyReply;
@property(copy) NSString *spoken;
@property BOOL delay;
@property(copy) FDCompletion pending;
@end
@implementation FDStub
- (instancetype)init {
    if ((self = [super init])) {
        self.window = (id)[FDControl new];
        self.service = (id)[FDControl new];
        self.bridge = (id)[FDControl new];
        self.refreshButton = (id)[FDControl new];
        self.accessButton = (id)[FDControl new];
        self.benchmark = (id)[FDControl new];
        self.notice = (id)[FDControl new];
        self.serviceText = (id)[FDControl new];
        self.bridgeText = (id)[FDControl new];
        self.latencyText = (id)[FDControl new];
    }
    return self;
}
- (void)announce:(NSString *)message { self.spoken = message; }
- (FDPermission)missingPermissions {
    self.permissionChecks++;
    return self.missing;
}
- (void)showPermissions:(FDPermission)missing beforeStart:(BOOL)start {
    self.permissionSheets++;
    self.shownPermissions = missing;
    self.beforeStart = start;
}
- (void)confirmServiceStart { self.startConfirmations++; }
- (void)execute:(NSArray *)args done:(FDCompletion)done {
    if ([args isEqual:@[@"daemon", @"status"]]) {
        self.checks++;
        if (self.delay) self.pending = done;
        else done(self.statusCode, self.statusReply);
    } else if ([args isEqual:@[@"daemon", @"stop"]]) {
        self.stops++;
        self.statusCode = 4;
        self.statusReply = @{@"error":@"unavailable"};
        done(0, @"accepted");
    } else if ([args isEqual:@[@"connect", @"freehand", @"--check"]]) {
        done(self.bridgeCode, self.bridgeReply);
    } else if ([args.firstObject isEqual:@"latency"]) {
        done(0, self.latencyReply);
    } else {
        abort();
    }
}
@end

static NSDictionary *state(id value) {
    return @{@"status":@{@"session":@{@"state":value}}};
}

static void testPermissions(void) {
    assert([permissionURL(FDListen).absoluteString isEqual:@"x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"]);
    assert([permissionURL(FDPost).absoluteString hasSuffix:@"?Privacy_Accessibility"]);
    assert([permissionURL(FDCapture).absoluteString hasSuffix:@"?Privacy_ScreenCapture"]);
    assert([permissionURL(0).absoluteString hasSuffix:@"?Privacy"] && !permissionName(0));
    for (NSUInteger mask = 0; mask < 8; mask++) {
        FDStub *app = [FDStub new];
        app.statusCode = 4;
        app.statusReply = @{@"error":@"unavailable"};
        app.bridgeReply = @{@"registered":@NO};
        app.missing = mask;
        [app refresh];
        assert(app.accessButton.enabled && !app.permissionChecks);
        [app toggleService];
        assert(app.permissionChecks == 1 && app.startConfirmations == (mask == 0));
        assert(app.permissionSheets == (mask != 0));
        if (mask) assert(app.beforeStart && app.shownPermissions == mask);
        [app permissions];
        assert(app.permissionChecks == 2 && !app.beforeStart && app.shownPermissions == mask);
        app.statusCode = 0;
        app.statusReply = @{@"status":@{@"session":@{@"state":@"paused", @"pause_cause":@"monitor_lost"}}};
        [app refresh];
        assert([app.notice.stringValue containsString:@"Разрешения macOS"]);
        assert(![app.notice.stringValue containsString:@"session resume"]);
        [app toggleService];
        assert(app.stops == 1 && !app.running && app.permissionChecks == 2);
        [app lock:YES];
        [app permissions];
        [app toggleService];
        assert(!app.accessButton.enabled && app.permissionChecks == 2);
        app.portable = YES;
        [app lock:NO];
        [app permissions];
        [app toggleService];
        assert(!app.accessButton.enabled && app.permissionChecks == 2);
    }
}

static void testVoiceHandover(void) {
    FDStub *app = [FDStub new];
    __block BOOL prepared = NO;
    app.statusCode = 4;
    app.statusReply = @{@"error":@"unavailable"};
    [app prepareVoice:^(NSString *error) { prepared = !error; }];
    assert(prepared && !app.stops && !app.startConfirmations);
    app.missing = FDListen;
    [app prepareVoice:^(NSString *error) { prepared = !error; }];
    assert(!prepared && !app.stops && app.permissionSheets == 1 && !app.beforeStart);
    app.missing = 0;
    NSDictionary *ready = @{@"session":@{@"state":@"ready", @"session_id":@"a"},
        @"grant_owner":NSNull.null, @"active_jobs":@0, @"permission_pending":@NO,
        @"watch":@{@"state":@"idle"}, @"recording":@{@"state":@"idle"}};
    assert(idleService(@{@"status":ready}) && !idleService(NSNull.null));
    NSMutableDictionary *stopped = [ready mutableCopy];
    stopped[@"session"] = @{@"state":@"terminated", @"session_id":@"a"};
    assert(idleService(@{@"status":stopped}));
    stopped[@"active_jobs"] = @1;
    assert(!idleService(@{@"status":stopped}));
    app.statusCode = 0;
    for (NSDictionary *change in @[@{@"grant_owner":@"voice"}, @{@"active_jobs":@1},
          @{@"permission_pending":@YES}, @{@"watch":@{@"state":@"watching"}},
          @{@"recording":@{@"state":@"recording"}}, @{@"session":@{@"state":@"listening", @"session_id":@"a"}}]) {
        NSMutableDictionary *status = [ready mutableCopy];
        [status addEntriesFromDictionary:change];
        app.statusReply = @{@"status":status};
        prepared = YES;
        [app prepareVoice:^(NSString *error) { prepared = !error; }];
        assert(!prepared && !app.stops);
    }
    app.delay = YES;
    app.statusCode = 4;
    app.statusReply = @{@"error":@"unavailable"};
    [app prepareVoice:^(NSString *error) { (void)error; abort(); }];
    [app voiceActive:NO];
    app.pending(app.statusCode, app.statusReply);
    app.pending = nil;
    assert(!app.stops);
}

static void testWindow(void) {
    FDStub *app = [FDStub new];
    NSNotification *key = [NSNotification notificationWithName:NSWindowDidBecomeKeyNotification object:app.window];
    app.statusCode = 4;
    app.statusReply = @{@"error":@"unavailable"};
    app.bridgeReply = @{@"registered":@NO};
    [app refresh];
    assert(!app.running && app.service.enabled && !app.registered && app.bridge.enabled);
    app.statusCode = 0;
    app.statusReply = state(@"ready");
    app.bridgeReply = @{@"registered":@YES};
    [app windowDidBecomeKey:key];
    assert(app.running && app.registered && [app.spoken containsString:@"MCP"]);
    assert([app.service.accessibilityLabel containsString:@"Остановить"]);
    assert([app.bridge.accessibilityLabel containsString:@"Отключить"]);
    app.statusReply = state(@"paused");
    [app refresh];
    assert(app.running && [app.notice.stringValue containsString:@"session resume"]);
    app.statusReply = @{@"status":@{@"session":@{@"state":@"paused", @"error_pause":@YES}}};
    [app refresh];
    assert([app.notice.stringValue containsString:@"ошибки"]);
    app.statusReply = @{@"status":@{@"session":@{@"state":@"paused", @"pause_cause":@"monitor_lost"}}};
    [app refresh];
    assert([app.notice.stringValue containsString:@"мониторинг"]);
    app.statusReply = state(@"terminated");
    [app refresh];
    assert(app.running && [app.serviceText.stringValue containsString:@"завершён"]);
    app.bridgeCode = 3;
    app.bridgeReply = @{@"error":@"freehand_config"};
    [app refresh];
    assert(!app.bridge.enabled && !app.registered && app.service.enabled);
    [app toggleBridge];

    app.bridgeCode = 0;
    for (id value in @[@{}, NSNull.null, @1, @"", @[], @{@"status":NSNull.null}, state(@42)]) {
        app.statusReply = value;
        app.bridgeReply = @{@"registered":value};
        app.latencyReply = @{@"total":value};
        [app refresh];
        assert(!app.busy && !app.service.enabled && !app.bridge.enabled);
        [app measure];
        assert([app.latencyText.stringValue containsString:@"Ошибка"]);
    }
    app.latencyReply = @{@"total":@{@"p50_ms":@95, @"p95_ms":@112}};
    [app measure];
    assert([app.spoken containsString:@"112"]);
    app.statusCode = 5;
    app.statusReply = @{@"error":@"permission_denied"};
    app.bridgeReply = @{@"registered":@"false"};
    [app refresh];
    assert(!app.service.enabled && !app.bridge.enabled && [app.notice.stringValue containsString:@"запрещён"]);
    app.statusCode = FDTimeout;
    app.bridgeReply = @{@"registered":@NO};
    [app refresh];
    assert(app.refreshButton.enabled && !app.service.enabled && app.bridge.enabled);

    FDControl *window = (id)app.window;
    window.miniaturized = YES;
    [app applicationShouldHandleReopen:(id)app hasVisibleWindows:NO];
    assert(window.shown && !window.miniaturized);
    app.statusCode = 0;
    app.delay = YES;
    int before = app.checks;
    [app windowDidBecomeKey:key];
    [app windowDidBecomeKey:key];
    assert(app.busy && app.checks == before + 1);
    app.delay = NO;
    app.statusReply = state(@"ready");
    app.pending(0, state(@"paused"));
    app.pending = nil;
    assert(app.checks == before + 2 && !app.busy && app.service.enabled);
    assert(![app.notice.stringValue containsString:@"session resume"]);
    app.portable = YES;
    [app refresh];
    assert(!app.service.enabled && !app.bridge.enabled && app.benchmark.enabled);
}

static void testCommands(void) {
    id reply;
    NSURL *shell = [NSURL fileURLWithPath:@"/bin/sh"];
    assert(timeoutFor((@[@"daemon", @"start"])) > 75);
    assert(runCLI(shell, (@[@"-c", @"printf '\"accepted\"'"]), 2, &reply) == 0);
    assert([reply isEqual:@"accepted"]);
    assert(runCLI(shell, (@[@"-c", @"printf '{}'; exit 4"]), 2, &reply) == 4);
    assert(runCLI(shell, (@[@"-c", @"exit 0"]), 2, &reply) == FDInvalidReply);
    assert(runCLI(shell, (@[@"-c", @"printf null"]), 2, &reply) == FDInvalidReply);
    assert(runCLI(shell, (@[@"-c", @"printf '{'"]), 2, &reply) == FDInvalidReply);
    assert(runCLI(shell, (@[@"-c", @"sleep 1 & printf '{}'"]), 0.5, &reply) == 0);

    NSString *mark = [NSTemporaryDirectory() stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    NSString *script = @"(sleep 0.65; printf done > \"$0\") & exec /bin/sleep 10";
    assert(runCLI(shell, (@[@"-c", script, mark]), 0.3, &reply) == FDTimeout);
    assert(!reply);
    for (int i = 0; i < 50 && ![NSFileManager.defaultManager fileExistsAtPath:mark]; i++) {
        [NSThread sleepForTimeInterval:0.05];
    }
    assert([NSFileManager.defaultManager fileExistsAtPath:mark]);
    [NSFileManager.defaultManager removeItemAtPath:mark error:NULL];
}

int main(void) {
    @autoreleasepool {
        testCommands();
        testPermissions();
        testVoiceHandover();
        testWindow();
        puts("FreeDive Launcher OK");
    }
    return 0;
}
