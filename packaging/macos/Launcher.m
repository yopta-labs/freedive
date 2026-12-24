#import "Controls.h"
#import "VoicePanel.h"
#import <CoreGraphics/CoreGraphics.h>
#import <fcntl.h>
#import <poll.h>
#import <signal.h>
#import <unistd.h>

typedef void (^FDCompletion)(int, id);
enum { FDLaunchError = -1, FDTimeout = -2, FDInvalidReply = -3 };

typedef NS_OPTIONS(NSUInteger, FDPermission) {
    FDListen = 1 << 0,
    FDPost = 1 << 1,
    FDCapture = 1 << 2,
};

static NSString *permissionName(FDPermission permission) {
    switch (permission) {
        case FDListen: return @"Мониторинг ввода";
        case FDPost: return @"Универсальный доступ";
        case FDCapture: return @"Запись экрана";
        default: return nil;
    }
}

static NSURL *permissionURL(FDPermission permission) {
    NSString *pane;
    switch (permission) {
        case FDListen: pane = @"Privacy_ListenEvent"; break;
        case FDPost: pane = @"Privacy_Accessibility"; break;
        case FDCapture: pane = @"Privacy_ScreenCapture"; break;
        default: pane = @"Privacy"; break;
    }
    return [NSURL URLWithString:[@"x-apple.systempreferences:com.apple.preference.security?" stringByAppendingString:pane]];
}

static NSDictionary *object(id value) {
    return [value isKindOfClass:NSDictionary.class] ? value : nil;
}

static BOOL boolean(id value) {
    return value && CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID();
}

static BOOL number(id value) {
    return [value isKindOfClass:NSNumber.class] && !boolean(value) && isfinite([value doubleValue]);
}

// Проверка готовности службы занимает до 60 секунд плюс ожидание последнего ответа IPC.
static NSTimeInterval timeoutFor(NSArray *args) {
    return [args isEqual:@[@"daemon", @"start"]] ? 90 : 25;
}

static int runCLI(NSURL *exe, NSArray<NSString *> *args, NSTimeInterval timeout, id *reply) {
    *reply = nil;
    NSTask *task = [[NSTask alloc] init];
    task.executableURL = exe;
    task.arguments = [args arrayByAddingObject:@"--json"];
    task.standardInput = NSFileHandle.fileHandleWithNullDevice;
    task.standardError = NSFileHandle.fileHandleWithNullDevice;
    NSPipe *pipe = [NSPipe pipe];
    task.standardOutput = pipe;
    int fd = pipe.fileHandleForReading.fileDescriptor;
    if (fcntl(fd, F_SETFL, O_NONBLOCK) < 0 || ![task launchAndReturnError:NULL]) return FDLaunchError;

    NSMutableData *data = [NSMutableData data];
    NSTimeInterval deadline = NSProcessInfo.processInfo.systemUptime + timeout;
    int error = FDTimeout;
    while (NSProcessInfo.processInfo.systemUptime < deadline) {
        BOOL running = task.running;
        char buffer[8192];
        ssize_t count = read(fd, buffer, sizeof(buffer));
        if (count > 0) {
            if (data.length + count > 1024 * 1024) {
                error = FDInvalidReply;
                break;
            }
            [data appendBytes:buffer length:(NSUInteger)count];
        } else if (count < 0 && errno == EINTR) {
            continue;
        } else if (count < 0 && errno != EAGAIN) {
            error = FDInvalidReply;
            break;
        } else if (!running) {
            if (task.terminationReason != NSTaskTerminationReasonExit) return FDLaunchError;
            id json = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingFragmentsAllowed error:NULL];
            if (!json || json == NSNull.null) return FDInvalidReply;
            *reply = json;
            return task.terminationStatus;
        } else if (count == 0) {
            usleep(10000);
        } else {
            struct pollfd p = { .fd = fd, .events = POLLIN };
            poll(&p, 1, 100);
        }
    }
    // У завершаемого CLI может быть дочерняя служба. Сигнал получает только процесс команды.
    pid_t pid = task.processIdentifier;
    if (pid > 0 && task.running) kill(pid, SIGKILL);
    return error;
}

static BOOL absentService(int code, id reply) {
    return code == 4 && [object(reply)[@"error"] isEqual:@"unavailable"];
}

static BOOL idleService(id reply) {
    NSDictionary *status = object(object(reply)[@"status"]);
    NSDictionary *session = object(status[@"session"]);
    id jobs = status[@"active_jobs"], pending = status[@"permission_pending"];
    BOOL idle = [session[@"state"] isEqual:@"ready"] || [session[@"state"] isEqual:@"terminated"];
    return idle && [session[@"session_id"] isKindOfClass:NSString.class]
        && [session[@"session_id"] length] && [status[@"grant_owner"] isEqual:NSNull.null]
        && (!session[@"grant_owner"] || [session[@"grant_owner"] isEqual:NSNull.null])
        && number(jobs) && [jobs isEqual:@0] && boolean(pending) && ![pending boolValue]
        && [object(status[@"recording"])[@"state"] isEqual:@"idle"]
        && [object(status[@"watch"])[@"state"] isEqual:@"idle"] && !status[@"still_export"];
}

@interface FDBackground : NSView
@end

@implementation FDBackground
- (void)drawRect:(NSRect)dirty {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(dirty);
}
@end

@interface FDLauncher : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property(strong) NSWindow *window;
@property(strong) FDVoicePanel *voice;
@property(strong) NSView *tools;
@property(strong) NSSegmentedControl *tabs;
@property BOOL terminating;
@property NSUInteger prepID;
@property(strong) NSButton *service, *bridge, *benchmark, *refreshButton, *accessButton;
@property(strong) NSTextField *serviceText, *bridgeText, *latencyText, *notice;
@property BOOL running, registered, busy, portable;
@property BOOL serviceKnown, bridgeKnown, refreshPending;
@end

@implementation FDLauncher

- (void)execute:(NSArray<NSString *> *)args done:(FDCompletion)done {
    NSURL *dir = NSBundle.mainBundle.executableURL.URLByDeletingLastPathComponent;
    NSURL *exe = [dir URLByAppendingPathComponent:@"freedive"];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        @autoreleasepool {
            id result;
            int status = runCLI(exe, args, timeoutFor(args), &result);
            dispatch_async(dispatch_get_main_queue(), ^{ done(status, result); });
        }
    });
}

- (void)construct {
    self.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 624, 610)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    self.window.delegate = self;
    self.window.title = @"FreeDive";
    self.window.titleVisibility = NSWindowTitleHidden;
    self.window.titlebarAppearsTransparent = YES;
    self.window.releasedWhenClosed = NO;
    self.window.contentView = [[FDBackground alloc] initWithFrame:self.window.contentView.bounds];
    NSView *root = self.window.contentView;
    NSImageView *icon = [NSImageView imageViewWithImage:NSApp.applicationIconImage];
    icon.frame = NSMakeRect(21, 529, 75, 75);
    [icon setAccessibilityElement:NO];
    [root addSubview:icon];
    label(root, @"FreeDive", NSMakeRect(103, 563, 200, 34), 27, NSFontWeightBold, NSColor.labelColor);
    NSString *version = [NSBundle.mainBundle objectForInfoDictionaryKey:@"FreeDiveRelease"] ?: @"dev";
    label(root, [@"Yopta Labs   /   " stringByAppendingString:version], NSMakeRect(104, 542, 220, 20), 13, NSFontWeightMedium, NSColor.secondaryLabelColor);
    self.tabs = [NSSegmentedControl segmentedControlWithLabels:@[@"Голос", @"Служба"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(changePage)];
    self.tabs.frame = NSMakeRect(354, 547, 248, 36);
    self.tabs.selectedSegment = 0;
    self.tabs.controlSize = NSControlSizeLarge;
    self.tabs.accessibilityLabel = @"Раздел FreeDive";
    [root addSubview:self.tabs];
    NSBox *divider = [[NSBox alloc] initWithFrame:NSMakeRect(27, 517, 570, 1)];
    divider.boxType = NSBoxSeparator;
    [root addSubview:divider];
    self.voice = [[FDVoicePanel alloc] initWithFrame:NSMakeRect(0, 0, 624, 516)];
    [root addSubview:self.voice];
    __weak FDLauncher *weakSelf = self;
    self.voice.prepare = ^(void (^done)(NSString *)) { [weakSelf prepareVoice:done]; };
    self.voice.activityChanged = ^(BOOL active) { [weakSelf voiceActive:active]; };
    self.tools = [[NSView alloc] initWithFrame:NSMakeRect(30, 30, 564, 470)];
    [root addSubview:self.tools];
    root = self.tools;
    root.hidden = YES;
    label(root, @"Фоновая служба", NSMakeRect(27, 404, 345, 31), 21, NSFontWeightSemibold, NSColor.labelColor);
    label(root, @"Для внешних агентов и Freehand", NSMakeRect(28, 381, 365, 23), 13, NSFontWeightRegular, NSColor.secondaryLabelColor);
    self.refreshButton = button(root, @"Обновить", NSMakeRect(427, 389, 113, 33), self, @selector(refresh));
    self.refreshButton.toolTip = @"Проверить состояние службы и подключения";
    NSBox *box = [[NSBox alloc] initWithFrame:NSMakeRect(26, 130, 512, 224)];
    box.boxType = NSBoxCustom;
    box.borderWidth = 1;
    box.borderColor = NSColor.separatorColor;
    box.fillColor = NSColor.controlBackgroundColor;
    box.cornerRadius = 14;
    box.titlePosition = NSNoTitle;
    box.contentViewMargins = NSZeroSize;
    [root addSubview:box];
    NSView *rows = box.contentView;
    NSArray *names = @[@"Управление экраном", @"Freehand", @"Время реакции"];
    NSArray *symbols = @[@"display", @"link", @"timer"];
    NSArray *colors = @[NSColor.systemBlueColor, NSColor.systemIndigoColor, NSColor.systemTealColor];
    NSMutableArray *subtitles = [NSMutableArray array];
    for (int i=0; i<3; i++) {
        CGFloat y = 148-i*74;
        NSImage *image = [NSImage imageWithSystemSymbolName:symbols[i] accessibilityDescription:nil];
        NSImageView *v = [NSImageView imageViewWithImage:image];
        v.imageScaling = NSImageScaleProportionallyUpOrDown;
        v.frame = NSMakeRect(19, y+25, 25, 25);
        v.contentTintColor = colors[i];
        [v setAccessibilityElement:NO];
        [rows addSubview:v];
        label(rows,names[i],NSMakeRect(59, y+36, 275, 21),15,NSFontWeightSemibold,NSColor.labelColor);
        [subtitles addObject:label(rows,@"",NSMakeRect(59, y+15, 292, 19),12.5,NSFontWeightRegular,NSColor.secondaryLabelColor)];
        if (i>0) {
            NSBox *line = [[NSBox alloc] initWithFrame:NSMakeRect(59, y+73, 435, 1)];
            line.boxType = NSBoxSeparator;
            [rows addSubview:line];
        }
    }
    self.serviceText = subtitles[0];
    self.bridgeText = subtitles[1];
    self.latencyText = subtitles[2];
    self.serviceText.stringValue = @"Проверяем службу…";
    self.bridgeText.stringValue = @"Проверяем подключение…";
    self.latencyText.stringValue = @"Виртуальный экран, без модели и сети";
    self.service = button(rows, @"Запустить", NSMakeRect(354, 168, 144, 34), self, @selector(toggleService));
    self.service.bezelColor = NSColor.controlAccentColor;

    self.bridge = button(rows, @"Подключить", NSMakeRect(354, 94, 144, 34), self, @selector(toggleBridge));
    self.benchmark = button(rows, @"Измерить", NSMakeRect(354, 20, 144, 34), self, @selector(measure));
    self.benchmark.accessibilityLabel = @"Измерить время реакции на виртуальном экране";
    self.refreshButton.accessibilityLabel = self.refreshButton.toolTip;
    self.notice = label(root,@"",NSMakeRect(30, 63, 502, 52),13,NSFontWeightRegular,NSColor.secondaryLabelColor);
    self.accessButton = button(root, @"Разрешения macOS", NSMakeRect(21, 18, 175, 35), self, @selector(permissions));
    button(root, @"Тест с агентом", NSMakeRect(196, 18, 172, 35), self, @selector(reactionTest));
    button(root, @"Инструкция", NSMakeRect(408, 18, 135, 35), self, @selector(guide));
    self.portable = [NSBundle.mainBundle.bundlePath hasPrefix:@"/Volumes/"] || [NSBundle.mainBundle.bundlePath containsString:@"/AppTranslocation/"];
    [self lock:NO];
    [self noticeDefault];
}

- (void)changePage {
    if (self.busy || self.voice.active) return;
    [self.window makeFirstResponder:nil];
    self.voice.hidden = self.tabs.selectedSegment == 1;
    self.tools.hidden = !self.voice.hidden;
    if (!self.tools.hidden) [self refresh];
}

- (void)voiceActive:(BOOL)active {
    ++self.prepID;
    self.tabs.enabled = !active && !self.busy;
    if (!active && self.terminating) [NSApp replyToApplicationShouldTerminate:YES];
}

- (void)waitForStop:(NSUInteger)token remaining:(NSUInteger)remaining done:(void (^)(NSString *))done {
    if (token != self.prepID) return;
    [self execute:@[@"daemon", @"status"] done:^(int code, id reply) {
        if (token != self.prepID) return;
        if (absentService(code, reply)) { done(nil); return; }
        if (!remaining) { done(@"Служба ещё работает. Проверьте её состояние и повторите запуск."); return; }
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 250 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
            [self waitForStop:token remaining:remaining-1 done:done];
        });
    }];
}

- (void)prepareVoice:(void (^)(NSString *))done {
    if (self.portable) { done(@"Перетащите FreeDive в «Программы» и откройте оттуда."); return; }
    if (self.busy) { done(@"Дождитесь проверки службы и повторите запуск."); return; }
    FDPermission missing = [self missingPermissions];
    if (!self.voice.needsInputAccess) missing &= ~FDPost;
    if (missing) {
        done(@"Разрешите управление экраном в macOS. Затем нажмите «Начать» снова.");
        [self showPermissions:missing beforeStart:NO];
        return;
    }
    NSUInteger token = self.prepID;
    [self execute:@[@"daemon", @"status"] done:^(int code, id reply) {
        if (token != self.prepID) return;
        if (absentService(code, reply)) { done(nil); return; }
        if (code || !idleService(reply)) {
            done(@"Проверьте вкладку «Служба». Завершите текущую работу и остановите фоновую службу перед запуском голоса.");
            return;
        }
        NSString *session = reply[@"status"][@"session"][@"session_id"];
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"Перейти к голосовому управлению?";
        alert.informativeText = @"Фоновая служба занимает экран. FreeDive остановит её и начнёт голосовой сеанс. Подключение внешних агентов можно будет вернуть во вкладке «Служба».";
        [alert addButtonWithTitle:@"Остановить службу и начать"];
        [alert addButtonWithTitle:@"Отмена"];
        [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result) {
            if (token != self.prepID) return;
            if (result != NSAlertFirstButtonReturn) { done(@"Запуск отменён. Служба продолжает работать."); return; }
            [self execute:@[@"daemon", @"status"] done:^(int rc, id check) {
                if (token != self.prepID) return;
                if (absentService(rc, check)) { done(nil); return; }
                if (rc || !idleService(check) || ![session isEqual:check[@"status"][@"session"][@"session_id"]]) {
                    done(@"Состояние службы изменилось. Проверьте вкладку «Служба».");
                    return;
                }
                [self execute:@[@"daemon", @"stop"] done:^(int status, id output) {
                    if (token != self.prepID) return;
                    if (status || ![output isEqual:@"accepted"]) { done(@"Не удалось остановить службу."); return; }
                    [self waitForStop:token remaining:12 done:done];
                }];
            }];
        }];
    }];
}

- (void)windowWillClose:(NSNotification *)notification {
    [self.voice close];
}

- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)app {
    [self.voice close];
    if (!self.voice.active) return NSTerminateNow;
    self.terminating = YES;
    return NSTerminateLater;
}

- (void)noticeDefault {
    self.notice.stringValue = self.portable
        ? @"Перетащите FreeDive в «Программы» и откройте оттуда. Тогда путь для Freehand сохранится после извлечения диска."
        : @"Служба остаётся активной после закрытия окна. Для экстренной остановки дважды нажмите Esc.";
}

- (void)lock:(BOOL)value {
    self.busy = value;
    self.tabs.enabled = !value && !self.voice.active;
    self.service.enabled = !value && !self.portable && self.serviceKnown;
    self.bridge.enabled = !value && !self.portable && self.bridgeKnown;
    self.refreshButton.enabled = !value;
    self.benchmark.enabled = !value;
    self.accessButton.enabled = !value && !self.portable;
}

- (void)announce:(NSString *)message {
    if (!self.window.keyWindow || !message.length) return;
    NSAccessibilityPostNotificationWithUserInfo(NSApp, NSAccessibilityAnnouncementRequestedNotification, @{
        NSAccessibilityAnnouncementKey: message, NSAccessibilityPriorityKey: @(NSAccessibilityPriorityMedium)
    });
}

- (NSString *)updateService:(int)code reply:(id)reply {
    NSDictionary *payload = object(reply);
    NSDictionary *session = object(object(payload[@"status"])[@"session"]);
    id state = session[@"state"];
    NSArray *states = @[@"ready", @"listening", @"running", @"editing", @"reviewing", @"paused", @"terminated"];
    self.running = !code && [state isKindOfClass:NSString.class] && [states containsObject:state];
    BOOL absent = absentService(code, reply);
    self.serviceKnown = self.running || absent;
    self.service.title = self.running ? @"Остановить" : @"Запустить";
    self.service.accessibilityLabel = [self.service.title stringByAppendingString:@" службу управления экраном"];
    if (absent) {
        self.serviceText.stringValue = @"Служба не обнаружена";
    } else if (!self.running) {
        self.serviceText.stringValue = code == FDTimeout ? @"Служба не отвечает" : @"Статус службы неизвестен";
        return [payload[@"error"] isEqual:@"permission_denied"]
            ? @"Доступ к службе запрещён. Проверьте, под какой учётной записью она запущена."
            : @"Не удалось проверить службу. Нажмите «Обновить» для повторной проверки.";
    } else if ([state isEqual:@"terminated"]) {
        self.serviceText.stringValue = @"Служба запущена, сеанс завершён";
        return @"Для нового сеанса остановите службу и запустите её снова.";
    } else if ([state isEqual:@"paused"]) {
        self.serviceText.stringValue = @"Служба запущена, ввод приостановлен";
        if ([session[@"pause_cause"] isEqual:@"monitor_lost"]) {
            return @"Откройте «Разрешения macOS» и проверьте мониторинг ввода. После проверки нажмите «Остановить», затем «Запустить».";
        }
        if ([session[@"error_pause"] isEqual:@YES]) {
            return @"Сеанс приостановлен из-за ошибки. Подробности доступны по команде freedive daemon logs.";
        }
        return @"Для продолжения используйте панель FreeDive или команду freedive session resume.";
    } else {
        self.serviceText.stringValue = @"Служба запущена";
    }
    return nil;
}

- (NSString *)updateBridge:(int)code reply:(id)reply {
    id registered = object(reply)[@"registered"];
    self.bridgeKnown = !code && boolean(registered);
    self.registered = self.bridgeKnown && [registered boolValue];
    self.bridge.title = self.registered ? @"Отключить" : @"Подключить";
    self.bridge.accessibilityLabel = [self.bridge.title stringByAppendingString:@" Freehand"];
    if (!self.bridgeKnown) {
        self.bridgeText.stringValue = code == FDTimeout ? @"Проверка не завершена" : @"Подключение не подтверждено";
        return code == 3 ? @"Проверьте config.json Freehand. Если запись freedive занята, она останется без изменений."
                         : @"Не удалось проверить подключение Freehand. Повторите проверку кнопкой «Обновить».";
    }
    self.bridgeText.stringValue = self.registered ? @"Подключён через MCP" : @"Не подключён";
    return nil;
}

- (void)finish:(NSString *)notice announcement:(NSString *)announcement {
    [self lock:NO];
    if (notice) self.notice.stringValue = notice;
    else [self noticeDefault];
    if (self.refreshPending) [self reload:nil];
    else [self announce:announcement];
}

- (void)reload:(NSString *)notice {
    self.refreshPending = NO;
    [self lock:YES];
    __block NSString *serviceNote = nil, *bridgeNote = nil;
    __block int pending = 2;
    void (^complete)(void) = ^{
        if (--pending) return;
        NSString *problem = serviceNote ?: bridgeNote;
        NSString *message = self.portable ? nil : (notice ?: problem);
        NSString *summary = [NSString stringWithFormat:@"%@. Freehand. %@. %@",
                              self.serviceText.stringValue, self.bridgeText.stringValue, message ?: @""];
        [self finish:message announcement:summary];
    };
    [self execute:@[@"daemon", @"status"] done:^(int code, id status) {
        serviceNote = [self updateService:code reply:status];
        complete();
    }];
    [self execute:@[@"connect", @"freehand", @"--check"] done:^(int code, id config) {
        bridgeNote = [self updateBridge:code reply:config];
        complete();
    }];
}

- (void)refresh {
    if (self.busy) self.refreshPending = YES;
    else [self reload:nil];
}

- (void)confirm:(NSAlert *)alert accepted:(void (^)(void))action {
    [self lock:YES];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (reply == NSAlertFirstButtonReturn) {
            action();
        } else {
            [self lock:NO];
            if (self.refreshPending) [self refresh];
        }
    }];
}

- (FDPermission)missingPermissions {
    FDPermission missing = 0;
    if (!CGPreflightListenEventAccess()) missing |= FDListen;
    if (!CGPreflightPostEventAccess()) missing |= FDPost;
    if (!CGPreflightScreenCaptureAccess()) missing |= FDCapture;
    return missing;
}

- (void)openPermission:(NSButton *)sender {
    FDPermission permission = (FDPermission)sender.tag;
    if (!permissionName(permission)) return;
    NSWindow *sheet = self.window.attachedSheet;
    if (sheet) [self.window endSheet:sheet returnCode:NSModalResponseCancel];
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    if (![workspace openURL:permissionURL(permission)]) [workspace openURL:permissionURL(0)];
}

- (NSView *)permissionList:(FDPermission)missing {
    NSView *list = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 400, 108)];
    for (NSUInteger i = 0; i < 3; i++) {
        FDPermission permission = 1u << i;
        CGFloat y = 72 - 36 * i;
        NSString *name = permissionName(permission);
        BOOL granted = !(missing & permission);
        label(list, name, NSMakeRect(0, y + 9, 190, 19), 13, NSFontWeightMedium, NSColor.labelColor);
        label(list, granted ? @"Есть доступ" : @"Нет доступа", NSMakeRect(192, y + 9, 98, 19),
              12, NSFontWeightRegular, granted ? NSColor.secondaryLabelColor : NSColor.labelColor);
        NSButton *open = button(list, @"Открыть", NSMakeRect(292, y + 1, 108, 34), self, @selector(openPermission:));
        open.tag = (NSInteger)permission;
        open.accessibilityLabel = [@"Открыть настройки. " stringByAppendingString:name];
    }
    return list;
}

- (void)showPermissions:(FDPermission)missing beforeStart:(BOOL)start {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = missing ? @"Проверьте доступ FreeDive" : @"Разрешения FreeDive";
    alert.informativeText = @"Мониторинг ввода позволяет остановить автоматизацию мышью или клавиатурой. "
        "Универсальный доступ нужен для управления, запись экрана - для снимков.\n\n"
        "Если FreeDive нет в списке, нажмите «+» и выберите его из «Программ». "
        "После изменений остановите службу, закройте FreeDive через ⌘Q и запустите заново.";
    alert.accessoryView = [self permissionList:missing];
    [alert addButtonWithTitle:@"Закрыть"].keyEquivalent = @"\e";
    if (start) [alert addButtonWithTitle:@"Продолжить с ограничениями…"].keyEquivalent = @"";
    [self lock:YES];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (start && reply == NSAlertSecondButtonReturn) {
            [self confirmServiceStart];
            return;
        }
        [self lock:NO];
        if (self.refreshPending) [self refresh];
    }];
}

- (void)permissions {
    if (self.busy) return;
    if (self.portable) {
        [self noticeDefault];
        return;
    }
    [self showPermissions:[self missingPermissions] beforeStart:NO];
}

- (void)toggleService {
    if (self.busy || self.voice.active || self.portable || !self.serviceKnown) return;
    if (self.running) {
        [self lock:YES];
        [self execute:@[@"daemon", @"stop"] done:^(int rc, id result) {
            if (rc || ![result isEqual:@"accepted"]) {
                [self reload:@"Не удалось подтвердить остановку службы. Проверьте её состояние."];
                return;
            }
            [self reload:@"Запрос на остановку службы отправлен."];
        }];
        return;
    }
    FDPermission missing = [self missingPermissions];
    if (missing) [self showPermissions:missing beforeStart:YES];
    else [self confirmServiceStart];
}

- (void)confirmServiceStart {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = @"Запустить службу FreeDive?";
    alert.informativeText = @"Служба сможет видеть экран и управлять вводом. Если настроена голосовая модель, "
                             "ей могут передаваться снимки и звук с микрофона. Закройте личные окна.";
    [alert addButtonWithTitle:@"Запустить"];
    [alert addButtonWithTitle:@"Отмена"];
    [self confirm:alert accepted:^{
        self.serviceText.stringValue = @"Запуск…";
        [self execute:@[@"daemon", @"start"] done:^(int rc, id result) {
            id pid = object(result)[@"pid"];
            if (!rc && number(pid) && [pid intValue] > 0) [self reload:nil];
            else if (rc == FDTimeout) [self reload:@"Время ожидания запуска истекло. Проверьте состояние службы."];
            else [self reload:@"Не удалось подтвердить запуск службы. Проверьте настройки и журнал freedive daemon logs."];
        }];
    }];
}

- (void)toggleBridge {
    if (self.busy || self.portable || !self.bridgeKnown) return;
    BOOL remove = self.registered;
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = remove ? @"Отключить Freehand?" : @"Подключить Freehand?";
    alert.informativeText = remove
        ? @"FreeDive удалит свою запись MCP из config.json. Уже открытые клиенты нужно перезапустить."
        : @"FreeDive добавит сервер MCP в config.json Freehand. Пока служба запущена, Freehand сможет запрашивать "
           "снимки и управлять вводом. Его модель может получить содержимое экрана.";
    [alert addButtonWithTitle:remove ? @"Отключить" : @"Подключить"];
    [alert addButtonWithTitle:@"Отмена"];
    [self confirm:alert accepted:^{
        [self execute:@[remove ? @"disconnect" : @"connect", @"freehand"] done:^(int rc, id result) {
            NSArray *expected = remove ? @[@"removed", @"already_disconnected"] : @[@"added", @"already_connected"];
            if (rc || ![result isKindOfClass:NSString.class] || ![expected containsObject:result]) {
                [self reload:@"Не удалось подтвердить изменение. Проверьте запись freedive в config.json Freehand."];
            } else {
                [self reload:remove ? @"Freehand отключён. Перезапустите открытые клиенты."
                                   : @"Перезапустите Freehand. Для работы инструментов запустите службу управления экраном."];
            }
        }];
    }];
}

- (void)measure {
    if (self.busy) return;
    [self lock:YES];
    self.latencyText.stringValue = @"Проверяем 20 целей…";
    [self execute:@[@"latency", @"--samples", @"20"] done:^(int rc, id result) {
        NSDictionary *total = object(object(result)[@"total"]);
        id p50 = total[@"p50_ms"], p95 = total[@"p95_ms"];
        if (rc || !number(p50) || !number(p95) || [p50 doubleValue] < 0 || [p95 doubleValue] < [p50 doubleValue]) {
            self.latencyText.stringValue = rc == FDTimeout ? @"Время ожидания истекло" : @"Ошибка измерения";
            [self finish:@"Измерение не завершилось. Повторите попытку." announcement:self.latencyText.stringValue];
            return;
        }
        self.latencyText.stringValue = [NSString stringWithFormat:@"Медиана %.1f мс   ·   p95 %.1f мс",
                                        [p50 doubleValue], [p95 doubleValue]];
        [self finish:@"Тест измеряет путь от виртуального кадра до клика по цели. Время ответа модели, "
                      "сеть и захват экрана macOS в результат не входят." announcement:self.latencyText.stringValue];
    }];
}

- (void)reactionTest {
    NSURL *page = [NSBundle.mainBundle URLForResource:@"reaction" withExtension:@"html"];
    if (!page || ![NSWorkspace.sharedWorkspace openURL:page]) {
        self.notice.stringValue = @"Не удалось открыть тест. Откройте reaction.html из каталога Contents/Resources в браузере.";
    }
}

- (void)guide {
    [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:@"https://github.com/yopta-labs/freedive#readme"]];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    [self construct];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    if (!self.tools.hidden && !self.busy) [self refresh];
}

- (void)windowDidBecomeKey:(NSNotification *)notification {
    if (!self.tools.hidden && !self.window.attachedSheet) [self refresh];
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    if (self.window.miniaturized) [self.window deminiaturize:nil];
    if (!visible) [self.window makeKeyAndOrderFront:nil];
    return YES;
}
@end

int main(void) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        __attribute__((objc_precise_lifetime)) FDLauncher *controller = [[FDLauncher alloc] init];
        app.delegate = controller;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        NSMenu *bar = [[NSMenu alloc] init];
        NSMenuItem *item = [bar addItemWithTitle:@"FreeDive" action:NULL keyEquivalent:@""];
        item.submenu = [[NSMenu alloc] init];
        [item.submenu addItemWithTitle:@"Скрыть FreeDive" action:@selector(hide:) keyEquivalent:@"h"];
        [item.submenu addItemWithTitle:@"Завершить FreeDive" action:@selector(terminate:) keyEquivalent:@"q"];
        NSMenuItem *edit = [bar addItemWithTitle:@"Правка" action:NULL keyEquivalent:@""];
        edit.submenu = [[NSMenu alloc] initWithTitle:@"Правка"];
        [edit.submenu addItemWithTitle:@"Отменить" action:@selector(undo:) keyEquivalent:@"z"];
        [edit.submenu addItemWithTitle:@"Вырезать" action:@selector(cut:) keyEquivalent:@"x"];
        [edit.submenu addItemWithTitle:@"Скопировать" action:@selector(copy:) keyEquivalent:@"c"];
        [edit.submenu addItemWithTitle:@"Вставить" action:@selector(paste:) keyEquivalent:@"v"];
        [edit.submenu addItemWithTitle:@"Выбрать всё" action:@selector(selectAll:) keyEquivalent:@"a"];
        NSMenuItem *window = [bar addItemWithTitle:@"Окно" action:NULL keyEquivalent:@""];
        window.submenu = [[NSMenu alloc] initWithTitle:@"Окно"];
        [window.submenu addItemWithTitle:@"Свернуть" action:@selector(performMiniaturize:) keyEquivalent:@"m"];
        [window.submenu addItemWithTitle:@"Закрыть" action:@selector(performClose:) keyEquivalent:@"w"];
        app.mainMenu = bar;
        [app run];
    }
    return 0;
}
