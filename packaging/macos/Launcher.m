#import <AppKit/AppKit.h>

typedef void (^FDCompletion)(int, NSDictionary *);

static NSTextField *label(NSView *view, NSString *text, NSRect frame, CGFloat size, NSFontWeight weight, NSColor *color) {
    NSTextField *field = [NSTextField wrappingLabelWithString:text];
    field.frame = frame;
    field.font = [NSFont systemFontOfSize:size weight:weight];
    field.textColor = color;
    [view addSubview:field];
    return field;
}

static NSButton *button(NSView *view, NSString *text, NSRect frame, id owner, SEL action) {
    NSButton *b = [NSButton buttonWithTitle:text target:owner action:action];
    b.frame = frame;
    b.bezelStyle = NSBezelStyleRounded;
    [view addSubview:b];
    return b;
}

static void execute(NSArray<NSString *> *args, FDCompletion done) {
    NSURL *exe = [NSBundle.mainBundle.executableURL.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"freedive"];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSTask *task = [[NSTask alloc] init];
        task.executableURL = exe;
        task.arguments = [args arrayByAddingObject:@"--json"];
        task.standardInput = NSFileHandle.fileHandleWithNullDevice;
        task.standardError = NSFileHandle.fileHandleWithNullDevice;
        NSPipe *pipe = [NSPipe pipe];
        task.standardOutput = pipe;
        int status = -1;
        NSDictionary *result = @{};
        if ([task launchAndReturnError:NULL]) {
            NSData *data = [pipe.fileHandleForReading readDataToEndOfFile];
            [task waitUntilExit];
            status = task.terminationStatus;
            id json = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingFragmentsAllowed error:NULL];
            if ([json isKindOfClass:NSDictionary.class]) result = json;
        }
        dispatch_async(dispatch_get_main_queue(), ^{ done(status, result); });
    });
}

@interface FDBackground : NSView
@end

@implementation FDBackground
- (void)drawRect:(NSRect)dirty {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(dirty);
}
@end

@interface FDLauncher : NSObject <NSApplicationDelegate>
@property(strong) NSWindow *window;
@property(strong) NSButton *service, *bridge, *benchmark, *refreshButton;
@property(strong) NSTextField *serviceText, *bridgeText, *latencyText, *notice;
@property BOOL running, registered, busy, portable;
@end

@implementation FDLauncher

- (void)construct {
    self.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 564, 460)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    self.window.title = @"FreeDive";
    self.window.titleVisibility = NSWindowTitleHidden;
    self.window.titlebarAppearsTransparent = YES;
    self.window.releasedWhenClosed = NO;
    self.window.contentView = [[FDBackground alloc] initWithFrame:self.window.contentView.bounds];
    NSView *root = self.window.contentView;
    NSImageView *icon = [NSImageView imageViewWithImage:NSApp.applicationIconImage];
    icon.frame = NSMakeRect(22, 369, 75, 75);
    [root addSubview:icon];
    label(root, @"FreeDive", NSMakeRect(108, 404, 300, 34), 27, NSFontWeightBold, NSColor.labelColor);
    NSString *version = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"] ?: @"dev";
    label(root, [@"Yopta Labs   /   " stringByAppendingString:version], NSMakeRect(109, 381, 290, 20), 13, NSFontWeightMedium, NSColor.secondaryLabelColor);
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
    self.service.keyEquivalent = @"\r";
    self.bridge = button(rows, @"Подключить", NSMakeRect(354, 94, 144, 34), self, @selector(toggleBridge));
    self.benchmark = button(rows, @"Измерить", NSMakeRect(354, 20, 144, 34), self, @selector(measure));
    self.notice = label(root,@"",NSMakeRect(30, 63, 502, 52),13,NSFontWeightRegular,NSColor.secondaryLabelColor);
    button(root, @"Разрешения macOS", NSMakeRect(21, 18, 175, 35), self, @selector(permissions));
    button(root, @"Инструкция", NSMakeRect(408, 18, 135, 35), self, @selector(guide));
    self.portable = [NSBundle.mainBundle.bundlePath hasPrefix:@"/Volumes/"] || [NSBundle.mainBundle.bundlePath containsString:@"/AppTranslocation/"];
    [self noticeDefault];
}

- (void)noticeDefault {
    self.notice.stringValue = self.portable
        ? @"Перетащите FreeDive в «Программы» и откройте оттуда. Тогда путь для Freehand сохранится после извлечения диска."
        : @"Служба остаётся активной после закрытия окна. Для экстренной остановки дважды нажмите Esc.";
}

- (void)lock:(BOOL)value {
    self.busy = value;
    self.service.enabled = !value && !self.portable;
    self.bridge.enabled = !value && !self.portable;
    self.refreshButton.enabled = !value;
    self.benchmark.enabled = !value;
}

- (void)reload:(NSString *)notice {
    [self lock:YES];
    execute(@[@"daemon", @"status"], ^(int code, NSDictionary *status) {
        self.running = code == 0;
        NSString *state = status[@"status"][@"session"][@"state"];
        BOOL paused = [state isEqualToString:@"paused"] || [state isEqualToString:@"terminated"];
        self.serviceText.stringValue = self.running ? (paused ? @"Служба запущена, ввод приостановлен" : @"Служба запущена") : (code==4 ? @"Служба остановлена" : @"Служба недоступна");
        self.service.title = self.running ? @"Остановить" : @"Запустить";
        execute(@[@"connect", @"freehand", @"--check"], ^(int rc, NSDictionary *cfg) {
            self.registered = rc == 0 && [cfg[@"registered"] boolValue];
            self.bridgeText.stringValue = rc ? @"Проверьте настройки Freehand" :
                (self.registered ? @"Подключён через MCP" : @"Не подключён");
            self.bridge.title = self.registered ? @"Отключить" : @"Подключить";
            [self lock:NO];
            if (notice) self.notice.stringValue = notice;
            else [self noticeDefault];
            if (paused && !notice) self.notice.stringValue = @"Проверьте разрешения на запись экрана, универсальный доступ и мониторинг ввода. Затем перезапустите службу.";
            if (rc && !self.portable) self.notice.stringValue = @"Не удалось проверить config.json. Возможно, в Freehand уже зарегистрирована другая копия FreeDive.";
        });
    });
}

- (void)refresh {
    if (!self.busy) [self reload:nil];
}

- (void)toggleService {
    if (self.running) {
        [self lock:YES];
        execute(@[@"daemon", @"stop"], ^(int rc, NSDictionary *result) {
            [self reload:rc ? @"Не удалось остановить службу. Проверьте её состояние." : @"Запрос на остановку службы отправлен."];
        });
        return;
    }
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = @"Запустить службу FreeDive?";
    alert.informativeText = @"Служба сможет видеть экран и управлять вводом. Если настроена голосовая модель, ей могут передаваться снимки и звук с микрофона. Закройте личные окна.";
    [alert addButtonWithTitle:@"Запустить"];
    [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (reply != NSAlertFirstButtonReturn) return;
        [self lock:YES];
        self.serviceText.stringValue = @"Запуск…";
        execute(@[@"daemon", @"start"], ^(int rc, NSDictionary *result) {
            [self reload:rc ? @"Не удалось запустить службу. Проверьте разрешения macOS, настройки модели и журнал freedive daemon logs." : nil];
        });
    }];
}

- (void)toggleBridge {
    BOOL remove = self.registered;
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = remove ? @"Отключить Freehand?" : @"Подключить Freehand?";
    alert.informativeText = remove
        ? @"FreeDive удалит свою запись MCP из config.json. Уже открытые клиенты нужно перезапустить."
        : @"FreeDive добавит сервер MCP в config.json Freehand. Пока служба запущена, Freehand сможет запрашивать снимки и управлять вводом. Его модель может получить содержимое экрана.";
    [alert addButtonWithTitle:remove ? @"Отключить" : @"Подключить"];
    [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (reply != NSAlertFirstButtonReturn) return;
        [self lock:YES];
        execute(@[remove ? @"disconnect" : @"connect", @"freehand"], ^(int rc, NSDictionary *result) {
            [self reload:rc ? @"Проверьте, доступен ли файл настроек Freehand для записи." :
                (remove ? @"Freehand отключён. Перезапустите открытые клиенты." : @"Перезапустите Freehand. Для работы инструментов запустите службу управления экраном.")];
        });
    }];
}

- (void)measure {
    [self lock:YES];
    self.latencyText.stringValue = @"Проверяем 20 целей…";
    execute(@[@"latency", @"--samples", @"20"], ^(int rc, NSDictionary *result) {
        [self lock:NO];
        NSDictionary *t = result[@"total"];
        self.latencyText.stringValue = rc || !t ? @"Ошибка измерения" :
            [NSString stringWithFormat:@"Медиана %.1f мс   ·   p95 %.1f мс", [t[@"p50_ms"] doubleValue], [t[@"p95_ms"] doubleValue]];
        self.notice.stringValue = @"Тест измеряет путь от виртуального кадра до клика по цели. Время ответа модели, сеть и захват экрана macOS в результат не входят.";
    });
}

- (void)permissions {
    [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.security?Privacy"]];
}

- (void)guide {
    [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:@"https://github.com/yopta-labs/freedive#readme"]];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    [self construct];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [self refresh];
}

- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app { return YES; }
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
        [item.submenu addItemWithTitle:@"Завершить FreeDive" action:@selector(terminate:) keyEquivalent:@"q"];
        app.mainMenu = bar;
        [app run];
    }
    return 0;
}
