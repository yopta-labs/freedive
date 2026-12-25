#import "VoicePanel.h"
#import "Controls.h"
#import "VoiceKeychain.h"
#import "VoiceProcess.h"
#import <AVFoundation/AVFoundation.h>

static NSArray<NSDictionary *> *voiceProfiles(void) {
    return @[
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-6.1-terra", @"name":@"GPT-6.1 Terra"},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-6-luna", @"name":@"GPT-6 Luna"},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-5.6-luna", @"name":@"GPT-5.6 Luna"},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-6.2-sol", @"name":@"GPT-6.2 Sol"},
        @{@"provider":@"RouterAI", @"id":@"anthropic/claude-haiku-5.5", @"name":@"Claude Haiku 5.5"},
        @{@"provider":@"RouterAI", @"id":@"google/gemini-3.8-flash", @"name":@"Gemini 3.8 Flash"},
        @{@"provider":@"RouterAI", @"id":@"google/gemini-4-hydrogen", @"name":@"Gemini 4 Hydrogen"},
        @{@"provider":@"RouterAI", @"id":@"deepseek/deepseek-v4.1-flash-1214", @"name":@"DeepSeek 4.1 Flash"},
        @{@"provider":@"RouterAI", @"id":@"qwen/qwen4-35b-a3b", @"name":@"Qwen4 35B"},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-6.1-terra", @"name":@"Terra Priority", @"priority":@YES},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-6-luna", @"name":@"GPT-6 Luna Priority", @"priority":@YES},
        @{@"provider":@"RouterAI", @"id":@"openai/gpt-5.6-luna", @"name":@"GPT-5.6 Luna Priority", @"priority":@YES},
        @{@"provider":@"OpenAI", @"id":@"gpt-6.1-terra", @"name":@"GPT-6.1 Terra"},
        @{@"provider":@"OpenAI", @"id":@"gpt-realtime-2.1", @"name":@"GPT-Realtime-2.1", @"live":@YES},
        @{@"provider":@"Google", @"id":@"gemini-4-live", @"name":@"Gemini 4 Live", @"live":@YES}
    ];
}

static NSURL *keyPage(NSString *provider) {
    NSString *url = @{@"RouterAI":@"https://routerai.ru/settings/keys",
                      @"OpenAI":@"https://platform.openai.com/api-keys",
                      @"Google":@"https://aistudio.google.com/apikey"}[provider];
    return url ? [NSURL URLWithString:url] : nil;
}

static NSArray<NSString *> *modeIDs(void) {
    return @[@"standard", @"step_confirm", @"guide"];
}

static NSString *modeTitle(NSString *mode) {
    return @{@"standard":@"Обычный режим", @"step_confirm":@"С подтверждением",
             @"dry_run":@"Пробный режим", @"guide":@"Только подсказки"}[mode] ?: @"";
}

static NSString *problemText(NSString *code) {
    return @{
        @"network":@"RouterAI не отвечает. Проверьте подключение и повторите запуск.",
        @"no_display":@"Нет активного экрана. Включите дисплей, разблокируйте Mac и начните сеанс заново.",
        @"permission_capture":@"Не удалось получить снимок. Проверьте запись экрана, выбранный дисплей и исключённые приложения.",
        @"permission_post":@"macOS блокирует нажатия. Разрешите FreeDive «Универсальный доступ» и перезапустите приложение.",
        @"permission_monitor":@"Мониторинг ввода недоступен. Проверьте разрешение на вкладке «Служба» и перезапустите FreeDive.",
        @"auth":@"Проверьте ключ API и доступ к модели в аккаунте провайдера.",
        @"model":@"Модель отклонила запрос. Проверьте доступ или выберите другую модель.",
        @"balance":@"Недостаточно средств на счёте провайдера. Проверьте баланс в личном кабинете.",
        @"unpriced":@"В freedive.toml задан лимит расходов. Для этой модели FreeDive не может рассчитать стоимость, поэтому запуск остановлен.",
        @"limit":@"Достигнут лимит API. Проверьте баланс и повторите позже.",
        @"audio":@"Микрофон недоступен. Проверьте устройство ввода в настройках звука.",
        @"speech":@"Распознавание прервалось. Проверьте микрофон, сеть и ключ API.",
        @"busy":@"Экран занят. Остановите службу во вкладке «Служба» или закройте другой сеанс.",
        @"config":@"Проверьте настройки в freedive.toml и повторите запуск.",
        @"wake":@"В freedive.toml включена активация по слову. Этот режим несовместим с голосовым окном.",
        @"startup":@"Не удалось открыть сеанс. Проверьте разрешения macOS и устройство ввода.",
        @"blocked":@"Команда недоступна. Дождитесь окончания действия или проверьте паузу.",
        @"session":@"Не удалось выполнить команду. Проверьте доступ к экрану, сеть и модель.",
        @"protocol":@"Связь с FreeDive прервана. Запустите сеанс снова."
    }[code] ?: @"Сеанс прерван. Повторите запуск.";
}

static NSString *normalizedKey(NSString *input, NSString *provider) {
    NSCharacterSet *space = NSCharacterSet.whitespaceAndNewlineCharacterSet;
    NSString *key = [input stringByTrimmingCharactersInSet:space];
    if (![provider isEqual:@"RouterAI"]) return key;
    NSRange split = [key rangeOfString:@"="];
    if (split.location == NSNotFound || !split.location) return key;
    NSString *name = [[key substringToIndex:split.location] stringByTrimmingCharactersInSet:space];
    NSString *secret = [[key substringFromIndex:NSMaxRange(split)] stringByTrimmingCharactersInSet:space];
    if ([name rangeOfString:@"^[A-Za-z_][A-Za-z_0-9]*$" options:NSRegularExpressionSearch].location != NSNotFound
        && [secret hasPrefix:@"sk-"]) return secret;
    return key;
}

static BOOL validTarget(NSRunningApplication *app) {
    return app && !app.terminated && app.activationPolicy == NSApplicationActivationPolicyRegular
        && app.processIdentifier != NSRunningApplication.currentApplication.processIdentifier;
}

typedef NS_ENUM(NSInteger, FDMonitorState) {
    FDMonitorNormal,
    FDMonitorLost,
    FDMonitorWaiting,
    FDMonitorRestored,
};

@interface FDVoicePanel () <NSMenuDelegate>
@property(nonatomic, readwrite) BOOL active;
@property(nonatomic, strong) dispatch_queue_t credentialQueue;
@property(nonatomic) BOOL stopping, receivedState, reported;
@property(nonatomic, copy) NSString *openLine;
@property(nonatomic) BOOL textOnly, hasAudio, awaitingFocus;
@property(nonatomic) BOOL targetChosen;
@property(nonatomic) FDMonitorState monitorState;
@property(nonatomic) NSTimeInterval pausedAt;
@property(nonatomic, strong) NSLevelIndicator *level;
@property(nonatomic, strong) NSButton *startText;
@property(nonatomic, strong) NSButton *practice;
@property(nonatomic, strong) NSPopUpButton *target;
@property(nonatomic, strong) NSRunningApplication *lastApp;
@property(nonatomic, strong) NSTextField *targetLabel;
@property(nonatomic, copy) NSString *lastAction;
@property(nonatomic) NSUInteger attempt;
@property(nonatomic, copy) NSString *provider, *state;
@property(nonatomic, strong) NSImageView *mic;
@property(nonatomic, strong) NSTextField *heading, *detail, *descriptionLabel, *privacy, *profile, *logTitle, *empty;
@property(nonatomic, strong) NSTextField *spend;
@property(nonatomic) unsigned long long reportedSpend;
@property(nonatomic, strong) NSButton *startButton, *pauseButton, *stopButton, *sendButton, *remember, *forget, *clear;
@property(nonatomic, strong) NSPopUpButton *model, *mode, *transcription;
@property(nonatomic, strong) NSTextField *fixedTranscription;
@property(nonatomic, strong) NSSecureTextField *key;
@property(nonatomic, strong) NSTextField *command;
@property(nonatomic, strong) NSBox *settings;
@property(nonatomic, strong) NSScrollView *scroll;
@property(nonatomic, strong) NSTextView *history;
@property(nonatomic, strong) FDVoiceProcess *process;
@end

@implementation FDVoicePanel

- (BOOL)needsInputAccess {
    return self.mode.indexOfSelectedItem != 2;
}

- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        self.credentialQueue = dispatch_queue_create("freedive.voice.credentials", DISPATCH_QUEUE_SERIAL);
        [self buildControls];
        [self modelChanged];
        [self layoutSession:NO];
        [self showState:@"idle" detail:nil];
        if (NSApp.activationPolicy != NSApplicationActivationPolicyProhibited) {
            [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(activation:)
                name:NSWorkspaceDidActivateApplicationNotification object:nil];
            [self rememberTarget:NSWorkspace.sharedWorkspace.frontmostApplication];
        }
    }
    return self;
}

- (void)dealloc {
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
}

- (void)activation:(NSNotification *)note {
    [self rememberTarget:note.userInfo[NSWorkspaceApplicationKey]];
}

- (void)rememberTarget:(NSRunningApplication *)app {
    if (!validTarget(app) || self.awaitingFocus || self.targetChosen) return;
    self.lastApp = app;
    [self.target removeAllItems];
    [self.target addItemWithTitle:app.localizedName ?: @"Приложение"];
    self.target.lastItem.representedObject = app;
}

- (void)menuNeedsUpdate:(NSMenu *)menu {
    if (menu != self.target.menu || NSApp.activationPolicy == NSApplicationActivationPolicyProhibited) return;
    [menu removeAllItems];
    NSMenuItem *selected = nil;
    for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
        if (!validTarget(app)) continue;
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:app.localizedName ?: @"Приложение" action:nil keyEquivalent:@""];
        item.representedObject = app;
        [menu addItem:item];
        if ([app isEqual:self.lastApp]) selected = item;
    }
    if (!selected) {
        self.lastApp = nil;
        self.targetChosen = NO;
        selected = [menu insertItemWithTitle:@"Выберите открытое приложение" action:nil keyEquivalent:@"" atIndex:0];
        selected.enabled = NO;
    }
    [self.target selectItem:selected];
}

- (void)chooseTarget {
    NSRunningApplication *app = self.target.selectedItem.representedObject;
    if (!validTarget(app)) return;
    self.lastApp = app;
    self.targetChosen = YES;
    if (!self.textOnly && self.active) [app activateWithOptions:0];
}

- (void)pauseForTarget {
    [self.process send:@{@"type":@"pause"}];
    [self report:@"Не удалось перейти в выбранное окно. Продолжите сеанс, выберите открытое приложение и повторите команду."];
}

- (void)focusForSpeech {
    if (self.textOnly || self.awaitingFocus ||
        NSApp.activationPolicy == NSApplicationActivationPolicyProhibited) return;
    NSRunningApplication *app = self.lastApp;
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    if (validTarget(front)) {
        if (self.targetChosen && ![app isEqual:front]) [self pauseForTarget];
        else self.targetChosen = NO;
        return;
    }
    if (!NSApp.active || !validTarget(app) || ![app activateWithOptions:0]) {
        [self pauseForTarget];
        return;
    }
    NSUInteger attempt = self.attempt;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 300 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        if (!self.active || self.stopping || self.attempt != attempt || [self.state isEqual:@"paused"]) return;
        if (![app isEqual:NSWorkspace.sharedWorkspace.frontmostApplication]) [self pauseForTarget];
        else self.targetChosen = NO;
    });
}

- (void)buildControls {
    NSColor *primary = NSColor.labelColor, *secondary = NSColor.secondaryLabelColor;
    self.mic = [[NSImageView alloc] initWithFrame:NSMakeRect(28, 453, 39, 39)];
    self.mic.imageScaling = NSImageScaleProportionallyUpOrDown;
    [self.mic setAccessibilityElement:NO];
    [self addSubview:self.mic];
    self.heading = label(self, @"", NSMakeRect(78, 471, 287, 28), 21, NSFontWeightSemibold, primary);
    self.detail = label(self, @"", NSMakeRect(79, 441, 298, 31), 13, NSFontWeightRegular, secondary);
    self.startButton = button(self, @"Начать", NSMakeRect(453, 449, 150, 47), self, @selector(start));
    self.startButton.controlSize = NSControlSizeLarge;
    self.startButton.font = [NSFont systemFontOfSize:15 weight:NSFontWeightSemibold];
    self.startButton.bezelColor = NSColor.controlAccentColor;
    self.startButton.accessibilityLabel = @"Начать голосовое управление";
    self.startText = button(self, @"Без микрофона", NSMakeRect(306, 449, 146, 47), self, @selector(startTyping));
    self.startText.controlSize = NSControlSizeLarge;
    self.startText.toolTip = @"Управление компьютером текстом без доступа к микрофону";
    self.level = [[NSLevelIndicator alloc] initWithFrame:NSMakeRect(30, 430, 326, 7)];
    self.level.levelIndicatorStyle = NSLevelIndicatorStyleContinuousCapacity;
    self.level.minValue = 0;
    self.level.maxValue = 100;
    self.level.warningValue = 90;
    self.level.criticalValue = 99;
    self.level.accessibilityLabel = @"Уровень микрофона";
    [self addSubview:self.level];
    self.pauseButton = button(self, @"Пауза", NSMakeRect(371, 450, 131, 43), self, @selector(togglePause));
    [self.pauseButton sendActionOn:NSEventMaskLeftMouseDown];
    self.stopButton = button(self, @"Стоп", NSMakeRect(503, 450, 100, 43), self, @selector(stop));
    self.pauseButton.controlSize = self.stopButton.controlSize = NSControlSizeLarge;
    self.stopButton.bezelColor = NSColor.systemRedColor;
    self.stopButton.accessibilityLabel = @"Остановить голосовой сеанс";

    NSBox *box = self.settings = [[NSBox alloc] initWithFrame:NSMakeRect(26, 209, 572, 218)];
    box.boxType = NSBoxCustom;
    box.borderWidth = 1;
    box.borderColor = NSColor.separatorColor;
    box.fillColor = NSColor.controlBackgroundColor;
    box.cornerRadius = 14;
    box.titlePosition = NSNoTitle;
    box.contentViewMargins = NSZeroSize;
    [self addSubview:box];
    NSView *form = box.contentView;
    label(form, @"Провайдер и модель", NSMakeRect(18, 182, 200, 21), 14, NSFontWeightSemibold, primary);
    label(form, @"Управление", NSMakeRect(338, 182, 190, 21), 14, NSFontWeightSemibold, primary);
    self.model = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(14, 146, 303, 33) pullsDown:NO];
    NSString *saved = [NSUserDefaults.standardUserDefaults stringForKey:@"voiceModel"];
    for (NSDictionary *profile in voiceProfiles()) {
        [self.model addItemWithTitle:[NSString stringWithFormat:@"%@   ·   %@", profile[@"provider"], profile[@"name"]]];
        self.model.lastItem.representedObject = profile;
        if ([profile[@"id"] isEqual:saved] && ![profile[@"priority"] boolValue]) [self.model selectItem:self.model.lastItem];
    }
    self.model.accessibilityLabel = @"Провайдер и модель";
    [form addSubview:self.model];
    self.mode = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(334, 146, 223, 33) pullsDown:NO];
    for (NSString *mode in modeIDs()) [self.mode addItemWithTitle:modeTitle(mode)];
    self.mode.accessibilityLabel = @"Управление";
    self.mode.toolTip = @"Для важных действий выберите «С подтверждением» и сверяйте выбранную строку перед нажатием.";
    [form addSubview:self.mode];
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    NSUInteger mode = [modeIDs() indexOfObject:[defaults stringForKey:@"voiceMode"] ?: @""];
    [self.mode selectItemAtIndex:mode == NSNotFound ? 0 : (NSInteger)mode];
    self.model.target = self;
    self.model.action = @selector(modelChanged);
    self.descriptionLabel = label(form, @"", NSMakeRect(18, 125, 534, 20), 12.5, NSFontWeightRegular, secondary);
    label(form, @"Распознавание", NSMakeRect(18, 90, 137, 22), 14, NSFontWeightSemibold, primary);
    self.transcription = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(155, 85, 402, 33) pullsDown:NO];
    NSString *speech = [defaults stringForKey:@"voiceTranscription"];
    for (NSDictionary *option in @[
        @{@"name":@"GPT-4o mini Transcribe", @"id":@"openai/gpt-4o-mini-transcribe"},
        @{@"name":@"GPT-4o Transcribe", @"id":@"openai/gpt-4o-transcribe"},
        @{@"name":@"Qwen Audio 3.1 ASR Flash", @"id":@"qwen/qwen-audio-3.1-asr-flash"}
    ]) {
        [self.transcription addItemWithTitle:option[@"name"]];
        self.transcription.lastItem.representedObject = option[@"id"];
        if ([option[@"id"] isEqual:speech]) [self.transcription selectItem:self.transcription.lastItem];
    }
    self.transcription.accessibilityLabel = @"Распознавание русской речи";
    self.transcription.toolTip = @"Только для голосовых команд. Приоритет модели управления на распознавание не влияет.";
    [form addSubview:self.transcription];
    self.fixedTranscription = label(form, @"", NSMakeRect(159, 90, 397, 22), 14, NSFontWeightRegular, secondary);
    self.key = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(18, 49, 392, 30)];
    self.key.bezelStyle = NSTextFieldRoundedBezel;
    self.key.controlSize = NSControlSizeLarge;
    self.key.accessibilityLabel = @"Ключ API";
    [form addSubview:self.key];
    button(form, @"Получить ключ", NSMakeRect(417, 45, 141, 36), self, @selector(getKey));
    self.remember = [NSButton checkboxWithTitle:@"Сохранить в Связке ключей" target:nil action:NULL];
    self.remember.frame = NSMakeRect(17, 15, 322, 25);
    [form addSubview:self.remember];
    self.forget = button(form, @"Удалить ключ", NSMakeRect(415, 7, 145, 34), self, @selector(forgetKey));
    self.profile = label(self, @"", NSMakeRect(29, 391, 565, 25), 14, NSFontWeightMedium, secondary);
    self.spend = label(self, @"", NSMakeRect(422, 391, 172, 25), 14, NSFontWeightMedium, secondary);
    self.spend.alignment = NSTextAlignmentRight;
    self.spend.toolTip = @"Сумма по полученным отчётам RouterAI за сеанс, включая распознавание речи. Запросы без отчёта не учтены.";
    self.targetLabel = label(self, @"Приложение", NSMakeRect(29, 355, 117, 23), 14, NSFontWeightMedium, primary);
    self.target = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(139, 350, 462, 33) pullsDown:NO];
    self.target.autoenablesItems = NO;
    self.target.accessibilityLabel = @"Приложение для команды";
    [self.target addItemWithTitle:@"Перейдите в нужное окно или выберите его здесь"];
    self.target.menu.delegate = self;
    self.target.target = self;
    self.target.action = @selector(chooseTarget);
    [self addSubview:self.target];

    self.logTitle = label(self, @"Диалог", NSZeroRect, 16, NSFontWeightSemibold, primary);
    self.clear = button(self, @"Очистить", NSZeroRect, self, @selector(clearHistory));
    self.clear.controlSize = NSControlSizeSmall;
    self.practice = button(self, @"Проверить управление", NSZeroRect, self, @selector(openPractice));
    self.practice.controlSize = NSControlSizeSmall;
    self.practice.toolTip = @"Открыть упражнение с пробной заметкой в браузере";
    self.scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(26, 100, 572, 98)];
    self.scroll.hasVerticalScroller = YES;
    self.scroll.autohidesScrollers = YES;
    self.scroll.drawsBackground = NO;
    self.history = [[NSTextView alloc] initWithFrame:self.scroll.contentView.bounds];
    self.history.editable = NO;
    self.history.selectable = YES;
    self.history.drawsBackground = NO;
    self.history.textContainerInset = NSMakeSize(0, 3);
    self.history.autoresizingMask = NSViewWidthSizable;
    self.history.textContainer.widthTracksTextView = YES;
    self.history.accessibilityLabel = @"Диалог текущего сеанса";
    self.scroll.documentView = self.history;
    [self addSubview:self.scroll];
    self.empty = label(self, @"", NSZeroRect, 14, NSFontWeightRegular, secondary);
    self.command = [[NSTextField alloc] initWithFrame:NSMakeRect(27, 62, 455, 30)];
    self.command.bezelStyle = NSTextFieldRoundedBezel;
    self.command.controlSize = NSControlSizeLarge;
    self.command.accessibilityLabel = @"Текстовая команда";
    self.command.target = self;
    self.command.action = @selector(sendCommand);
    [self addSubview:self.command];
    self.sendButton = button(self, @"Отправить", NSMakeRect(485, 58, 117, 36), self, @selector(sendCommand));
    self.privacy = label(self, @"", NSMakeRect(29, 9, 570, 40), 12.5, NSFontWeightRegular, secondary);
}

- (void)layoutSession:(BOOL)active {
    self.settings.hidden = self.startButton.hidden = active;
    self.startText.hidden = active || [self.model.selectedItem.representedObject[@"live"] boolValue];
    self.level.hidden = !active || self.textOnly;
    self.targetLabel.hidden = self.target.hidden = !active;
    self.heading.frame = NSMakeRect(78, 471, active ? 287 : 228, 28);
    self.detail.frame = NSMakeRect(79, 441, active ? 288 : 227, 31);
    self.profile.hidden = self.stopButton.hidden = self.pauseButton.hidden = !active;
    self.spend.hidden = !active || !self.spend.stringValue.length;
    self.stopButton.enabled = active && !self.stopping;
    NSString *hint = active ? @"Введите команду и нажмите Return" : @"Текстовые команды доступны во время сеанса";
    self.command.placeholderAttributedString = [[NSAttributedString alloc] initWithString:hint attributes:@{
        NSForegroundColorAttributeName:NSColor.secondaryLabelColor}];
    CGFloat top = active ? 306 : 169;
    self.logTitle.frame = NSMakeRect(29, top+5, 245, 25);
    self.clear.frame = NSMakeRect(506, top+4, 95, 29);
    self.practice.frame = NSMakeRect(300, top+4, 198, 29);
    self.scroll.frame = NSMakeRect(26, 100, 572, top-100);
    self.empty.frame = NSMakeRect(30, top - (active ? 72 : 65), 560, active ? 69 : 60);
    if (active) {
        self.empty.stringValue = self.textOnly
            ? @"Выберите приложение и введите команду внизу.\nНапример, «Прокрути страницу вниз»."
            : @"Выберите приложение или перейдите в нужное окно.\nСкажите, например, «Прокрути страницу вниз».";
    } else {
        [self updateHint];
    }
    [self updateFooter];
    [self updateLog];
}

- (void)updateFooter {
    if (self.active && self.textOnly) {
        self.privacy.stringValue = @"Микрофон выключен. Перед отправкой FreeDive откроет выбранное приложение.\nДважды нажмите Esc для экстренной остановки.";
        return;
    }
    self.privacy.stringValue = self.active
        ? (![self.model.selectedItem.representedObject[@"live"] boolValue]
            ? @"Можно сказать «Пауза» или «Стоп». Экстренная остановка - дважды Esc.\nСверните окно, чтобы продолжить работу. Закрытие окна завершит сеанс."
            : @"Дважды нажмите Esc для экстренной остановки. Закрытие окна завершит сеанс.\nЧтобы оставить голосовое управление включённым, сверните окно.")
        : [NSString stringWithFormat:@"После запуска %@ может получать звук, команды и снимки экрана.\nЗакройте личные окна. Запросы оплачиваются по тарифу API.", self.provider];
}

- (void)updateKey {
    BOOL saved = [FDVoiceKeychain hasSavedFor:self.provider];
    NSString *hint = [NSString stringWithFormat:saved ? @"Ключ %@ сохранён. Можно ввести новый" : @"Ключ API %@", self.provider];
    self.key.placeholderAttributedString = [[NSAttributedString alloc] initWithString:hint attributes:@{
        NSForegroundColorAttributeName:NSColor.secondaryLabelColor}];
    self.forget.hidden = !saved;
    self.remember.title = saved ? @"Сохранить новый ключ при замене" : @"Сохранить в Связке ключей";
}

- (void)updateHint {
    self.empty.stringValue = [self.model.selectedItem.representedObject[@"live"] boolValue]
        ? @"Нажмите «Начать» и перейдите в нужное окно.\nСпросите, что сейчас на экране."
        : @"После запуска выберите приложение или перейдите в его окно.\nСкажите «Прокрути страницу вниз» или введите команду.";
}

- (void)modelChanged {
    NSString *provider = self.model.selectedItem.representedObject[@"provider"];
    if (![provider isEqual:self.provider]) {
        self.key.stringValue = @"";
        self.remember.state = NSControlStateValueOff;
        self.provider = provider;
        [self updateKey];
    }
    BOOL live = [self.model.selectedItem.representedObject[@"live"] boolValue];
    self.transcription.hidden = ![provider isEqual:@"RouterAI"];
    self.fixedTranscription.hidden = !self.transcription.hidden;
    self.fixedTranscription.stringValue = live ? @"Речь обрабатывает сама модель" : @"GPT-4o mini Transcribe";
    self.startText.hidden = live || self.active;
    if (!self.active) [self updateHint];
    if (live) {
        self.descriptionLabel.stringValue = @"Модель получает звук напрямую и может отвечать голосом.";
    } else if ([self.model.selectedItem.representedObject[@"priority"] boolValue]) {
        self.descriptionLabel.stringValue = @"Приоритет только на этот сеанс. Тариф дороже обычного.";
        self.descriptionLabel.textColor = NSColor.labelColor;
    } else if ([self.model.selectedItem.representedObject[@"id"] isEqual:@"openai/gpt-5.6-luna"]) {
        self.descriptionLabel.stringValue = @"Сверяйте номера и названия перед изменением записей.";
    } else if ([self.model.selectedItem.representedObject[@"id"] isEqual:@"openai/gpt-6-luna"]) {
        self.descriptionLabel.stringValue = @"Низкая цена запроса. Для важных действий включите подтверждение.";
    } else if ([self.model.selectedItem.representedObject[@"id"] isEqual:@"google/gemini-4-hydrogen"]) {
        self.descriptionLabel.stringValue = @"Может дольше обдумывать шаги. Для голоса нужен только ключ RouterAI.";
    } else {
        self.descriptionLabel.stringValue = [provider isEqual:@"RouterAI"]
            ? @"Один ключ RouterAI для речи и управления. Ответ текстом."
            : @"Один ключ OpenAI для речи и управления. Ответ текстом.";
    }
    if (![self.model.selectedItem.representedObject[@"priority"] boolValue]) self.descriptionLabel.textColor = NSColor.secondaryLabelColor;
    self.key.accessibilityLabel = [@"Ключ API " stringByAppendingString:provider];
    [self updateFooter];
}

- (void)getKey {
    NSURL *url = keyPage(self.provider);
    if (url) [NSWorkspace.sharedWorkspace openURL:url];
}

- (void)forgetKey {
    if (self.active) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"Удалить ключ %@ из Связки ключей?", self.provider];
    alert.informativeText = @"Ключ у провайдера останется действующим.";
    [alert addButtonWithTitle:@"Удалить"];
    [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (reply != NSAlertFirstButtonReturn) return;
        NSString *provider = self.provider;
        self.forget.enabled = NO;
        self.startButton.enabled = NO;
        dispatch_async(self.credentialQueue, ^{
            BOOL removed = [FDVoiceKeychain forget:provider];
            dispatch_async(dispatch_get_main_queue(), ^{
                self.forget.enabled = self.startButton.enabled = YES;
                if (!removed) [self report:@"Не удалось удалить ключ. Проверьте доступ к Связке ключей."];
                [self updateKey];
            });
        });
    }];
}

- (void)openPractice {
    NSURL *url = [NSBundle.mainBundle URLForResource:@"practice" withExtension:@"html"];
    if (!url || ![NSWorkspace.sharedWorkspace openURL:url]) {
        [self report:@"Не удалось открыть упражнение. Проверьте браузер по умолчанию."];
    } else {
        self.targetChosen = NO;
    }
}

- (void)updateLog {
    BOOL empty = self.history.string.length == 0;
    self.empty.hidden = !empty;
    self.clear.hidden = empty;
    NSRect rect = self.practice.frame;
    rect.origin.x = empty ? 403 : 300;
    self.practice.frame = rect;
    self.scroll.hidden = empty;
}

- (void)clearHistory {
    self.history.string = @"";
    self.openLine = nil;
    self.reported = NO;
    [self updateLog];
}

- (void)append:(NSString *)text from:(NSString *)author {
    if (!text.length) return;
    NSTextStorage *log = self.history.textStorage;
    BOOL step = [author isEqual:@"Шаги"];
    BOOL grouped = step || [author isEqual:@"Модель"];
    BOOL error = [author isEqual:@"Система"];
    [log beginEditing];
    if (![self.openLine isEqual:author]) {
        NSString *prefix = [NSString stringWithFormat:@"%@%@   ", log.length ? @"\n\n" : @"", author];
        [log appendAttributedString:[[NSAttributedString alloc] initWithString:prefix attributes:@{
            NSFontAttributeName:[NSFont systemFontOfSize:14 weight:NSFontWeightSemibold],
            NSForegroundColorAttributeName:error ? NSColor.systemRedColor : NSColor.labelColor
        }]];
    } else if (step) {
        text = [@" → " stringByAppendingString:text];
    }
    [log appendAttributedString:[[NSAttributedString alloc] initWithString:text attributes:@{
        NSFontAttributeName:[NSFont systemFontOfSize:14], NSForegroundColorAttributeName:NSColor.labelColor
    }]];
    if (log.length > 48000) {
        NSRange cutoff = [log.string rangeOfComposedCharacterSequencesForRange:NSMakeRange(0, log.length-40000)];
        [log deleteCharactersInRange:cutoff];
    }
    [log endEditing];
    self.openLine = grouped ? author : nil;
    [self updateLog];
    [self.history scrollRangeToVisible:NSMakeRange(log.length, 0)];
}

- (void)report:(NSString *)message {
    [self append:message from:@"Система"];
    NSAccessibilityPostNotificationWithUserInfo(self, NSAccessibilityAnnouncementRequestedNotification,
        @{NSAccessibilityAnnouncementKey:message, NSAccessibilityPriorityKey:@(NSAccessibilityPriorityHigh)});
}

- (void)showState:(NSString *)state detail:(NSString *)detail {
    NSDictionary *names = @{
        @"idle":@[@"Управление Mac", @"Микрофон выключен", @"mic.slash"],
        @"starting":@[@"Подготовка", @"Проверяем доступ…", @"mic"],
        @"listening":@[@"Слушаю", @"Скажите команду", @"waveform"],
        @"running":@[@"Выполняю команду", @"Дважды нажмите Esc для остановки", @"waveform"],
        @"reviewing":@[@"Нужно подтверждение", @"Проверьте действие на панели FreeDive", @"hand.raised"],
        @"ready":@[@"Микрофон выключен", @"Проверьте звук на панели FreeDive", @"mic.slash"],
        @"paused":@[@"На паузе", @"Микрофон выключен", @"pause.circle"],
        @"editing":@[@"Ввод текста", @"Микрофон выключен", @"keyboard"],
        @"stopping":@[@"Завершение", @"Останавливаем сеанс…", @"stop.circle"],
        @"terminated":@[@"Сеанс завершён", @"Микрофон выключен", @"mic.slash"]
    };
    NSArray *info = names[state];
    if (!info) {
        [self report:problemText(@"protocol")];
        [self stop];
        return;
    }
    if (([state isEqual:@"paused"] || [state isEqual:@"editing"]) && ![state isEqual:self.state]) {
        self.pausedAt = NSProcessInfo.processInfo.systemUptime;
    }
    self.state = state;
    self.practice.enabled = !self.stopping && ![state isEqual:@"starting"] &&
        ![state isEqual:@"running"] && ![state isEqual:@"reviewing"];
    BOOL listening = [state isEqual:@"listening"];
    BOOL paused = [state isEqual:@"paused"] || [state isEqual:@"editing"];
    BOOL keyboard = self.textOnly && ([state isEqual:@"ready"] || listening);
    if (paused || [state isEqual:@"ready"] || !self.active) {
        self.hasAudio = NO;
        self.level.doubleValue = 0;
    }
    if (listening && !self.hasAudio && !self.textOnly) info = @[@"Подключаю микрофон", @"Жду сигнал с устройства", @"mic"];
    if (keyboard) info = @[@"Готов к команде", @"Микрофон выключен", @"keyboard"];
    if (self.textOnly && [state isEqual:@"running"]) info = @[@"Выполняю команду", @"Микрофон выключен", @"keyboard"];
    self.heading.stringValue = info[0];
    self.detail.stringValue = detail ?: info[1];
    self.mic.image = [NSImage imageWithSystemSymbolName:info[2] accessibilityDescription:nil];
    self.mic.contentTintColor = self.hasAudio && !paused ? NSColor.systemGreenColor : NSColor.controlAccentColor;
    self.command.enabled = self.sendButton.enabled = self.active && !self.awaitingFocus
        && (keyboard || listening || [state isEqual:@"running"]);
    self.target.enabled = self.command.enabled && ![state isEqual:@"running"];
    self.pauseButton.title = paused ? @"Продолжить" : @"Пауза";
    self.pauseButton.enabled = self.active && self.receivedState && !self.stopping && ![state isEqual:@"terminated"];
    if (paused && self.monitorState == FDMonitorLost) {
        self.pauseButton.title = @"Подключить";
        self.detail.stringValue = @"Прерван мониторинг ввода";
    } else if (paused && self.monitorState == FDMonitorWaiting) {
        self.pauseButton.enabled = NO;
        self.detail.stringValue = @"Подвигайте мышью для проверки";
    } else if (paused && self.monitorState == FDMonitorRestored) {
        self.detail.stringValue = @"Мониторинг восстановлен";
    }
    if (![state isEqual:@"running"]) self.openLine = nil;
    if (self.window.keyWindow) NSAccessibilityPostNotification(self.heading, NSAccessibilityValueChangedNotification);
}

- (void)updateProfile:(NSString *)mode {
    self.profile.stringValue = [NSString stringWithFormat:@"%@   /   %@", self.model.title, modeTitle(mode)];
}

- (void)updateSpend:(NSDictionary *)event {
    NSNumber *amount = event[@"reported_router_microrub"];
    if ([self.provider isEqual:@"RouterAI"] && [amount isKindOfClass:NSNumber.class] && amount.doubleValue >= 0 && amount.unsignedLongLongValue >= self.reportedSpend) {
        self.reportedSpend = amount.unsignedLongLongValue;
        NSNumberFormatter *rub = [[NSNumberFormatter alloc] init];
        rub.locale = [NSLocale localeWithLocaleIdentifier:@"ru_RU"];
        rub.numberStyle = NSNumberFormatterDecimalStyle;
        rub.minimumFractionDigits = rub.maximumFractionDigits = 2;
        NSString *sum = amount.doubleValue > 0 && amount.doubleValue < 10000
            ? @"< 0,01" : [rub stringFromNumber:@(amount.doubleValue / 1000000.0)];
        self.spend.stringValue = [NSString stringWithFormat:@"За сеанс  %@ ₽", sum];
        self.spend.hidden = NO;
        self.profile.frame = NSMakeRect(29, 391, 387, 25);
    }
}

- (void)outcome:(NSDictionary *)event {
    self.openLine = nil;
    NSString *status = event[@"outcome"];
    BOOL answered = [event[@"answered"] boolValue];
    BOOL acted = [event[@"acted"] boolValue];
    NSDictionary *failure = [event[@"failure"] isKindOfClass:NSDictionary.class] ? event[@"failure"] : nil;
    if ([failure[@"kind"] isEqual:@"deadline"]) {
        [self report:@"Истекло время ожидания модели. Проверьте результат последнего действия перед повтором."];
    } else if ([status isEqual:@"applied_unverified"]) {
        [self append:@"Не все действия удалось подтвердить по экрану. Проверьте результат перед повтором." from:@"Результат"];
    } else if ([status isEqual:@"failed"] && acted) {
        [self report:@"Часть действий выполнена. Один или несколько шагов были отклонены или завершились ошибкой. Проверьте результат."];
    } else if ([status isEqual:@"failed"]) {
        [self report:[failure[@"stage"] isEqual:@"desktop"]
            ? @"Ввод заблокирован. Перейдите в нужное окно и проверьте доступ FreeDive к управлению Mac."
            : @"Команда прервана. Проверьте выбранное окно и состояние сеанса."];
    } else if ([status isEqual:@"completed"] && !answered) {
        if (acted) [self append:self.lastAction ?: @"Действие выполнено." from:@"Результат"];
        else [self report:@"Модель не вернула ответ или действие. Уточните команду."];
    }
    self.lastAction = nil;
}

- (void)action:(NSString *)name {
    if (![name isKindOfClass:NSString.class]) return;
    NSArray *messages = @{
        @"click":@[@"Нажимаю", @"Нажатие выполнено.", @"щелчок"],
        @"text":@[@"Ввожу текст", @"Текст отправлен в приложение.", @"ввод текста"],
        @"key":@[@"Нажимаю клавиши", @"Нажатия клавиш отправлены.", @"клавиши"],
        @"move":@[@"Перемещаю курсор", @"Курсор перемещён.", @"движение курсора"],
        @"scroll":@[@"Прокручиваю", @"Прокрутка выполнена.", @"прокрутка"],
        @"drag":@[@"Перетаскиваю", @"Перетаскивание выполнено.", @"перетаскивание"],
        @"guide":@[@"Показываю на экране", @"Разметка обновлена.", @"разметка"],
        @"native":@[@"Передаю команду", @"Команда отправлена приложению.", @"команда приложению"],
        @"inspect":@[@"Проверяю экран", @"Экран проверен.", @"осмотр"],
        @"wait":@[@"Жду изменения", @"Ожидание завершено.", @"ожидание"],
        @"sequence":@[@"Выполняю серию действий", @"Серия действий завершена.", @"серия действий"]
    }[name];
    if (!messages) return;
    self.lastAction = messages[1];
    [self append:messages[2] from:@"Шаги"];
    if ([self.state isEqual:@"running"]) self.heading.stringValue = messages[0];
}

- (void)receive:(NSDictionary *)event {
    if (!self.active || self.stopping) return;
    NSString *type = event[@"type"];
    if ([type isEqual:@"state"]) {
        self.receivedState = YES;
        if ([event[@"mode"] isKindOfClass:NSString.class]) [self updateProfile:event[@"mode"]];
        NSString *detail = nil;
        if ([event[@"cause"] isEqual:@"monitor_lost"]) {
            if (self.monitorState == FDMonitorNormal) self.monitorState = FDMonitorLost;
            [self report:@"Нажмите «Подключить» и подвигайте мышью. Если это не помогло, проверьте мониторинг ввода в «Служба» → «Разрешения macOS»."];
        } else if ([event[@"cause"] isEqual:@"no_progress"]) {
            detail = @"Нет прогресса";
            [self report:@"Не удалось подтвердить активное окно или результат действия. Проверьте, что уже сделано, и выберите нужное окно перед продолжением."];
        } else if ([event[@"cause"] isEqual:@"physical_takeover"] || [event[@"cause"] isEqual:@"external_input"]) {
            detail = @"Вы перехватили управление";
        } else if ([event[@"error_pause"] isEqual:@YES]) {
            detail = @"Ошибка при выполнении команды";
        }
        if (![event[@"state"] isEqual:@"paused"]) self.monitorState = FDMonitorNormal;
        [self showState:event[@"state"] detail:detail];
    } else if ([type isEqual:@"monitor_failed"] || [type isEqual:@"monitor_waiting"] || [type isEqual:@"monitor_restored"]) {
        self.monitorState = [type isEqual:@"monitor_restored"] ? FDMonitorRestored
            : ([type isEqual:@"monitor_waiting"] ? FDMonitorWaiting : FDMonitorLost);
        if ([self.state isEqual:@"paused"]) {
            [self showState:self.state detail:nil];
            if (self.monitorState == FDMonitorLost) [self report:problemText(@"permission_monitor")];
        }
    } else if ([type isEqual:@"level"]) {
        if (self.textOnly || [self.state isEqual:@"paused"] || [self.state isEqual:@"editing"]) return;
        if (!self.hasAudio) {
            self.hasAudio = YES;
            if ([self.state isEqual:@"listening"]) [self showState:@"listening" detail:nil];
        }
        self.level.doubleValue = [event[@"value"] doubleValue];
    } else if ([type isEqual:@"hearing"] || [type isEqual:@"recognizing"]) {
        if (![self.state isEqual:@"paused"] && ![self.state isEqual:@"reviewing"]) {
            BOOL hearing = [type isEqual:@"hearing"];
            self.heading.stringValue = hearing ? @"Слышу вас" : @"Распознаю речь";
            self.detail.stringValue = hearing ? @"Пауза завершит фразу" : @"Жду расшифровку";
            if (hearing) [self focusForSpeech];
        }
    } else if ([type isEqual:@"speech_empty"] || [type isEqual:@"speech_timeout"]) {
        [self report:[type isEqual:@"speech_empty"] ? @"Не удалось разобрать фразу. Повторите команду."
            : @"Распознавание заняло слишком много времени. Проверьте сеть и повторите команду."];
        if ([self.state isEqual:@"listening"]) [self showState:@"listening" detail:nil];
    } else if ([type isEqual:@"action"]) {
        [self action:event[@"name"]];
    } else if ([type isEqual:@"spend"]) {
        [self updateSpend:event];
    } else if ([type isEqual:@"outcome"]) {
        [self outcome:event];
    } else if ([type isEqual:@"transcript"]) {
        [self append:event[@"text"] from:@"Вы"];
        if ([self.state isEqual:@"listening"]) [self showState:@"listening" detail:nil];
    } else if ([type isEqual:@"text"]) {
        [self append:event[@"text"] from:@"Модель"];
    } else if ([type isEqual:@"error"]) {
        self.reported = ![event[@"code"] isEqual:@"blocked"] && ![event[@"code"] isEqual:@"session"];
        [self report:problemText(event[@"code"])];
    }
}

- (void)finish:(NSString *)problem {
    if (!self.active) return;
    ++self.attempt;
    self.active = self.stopping = NO;
    self.textOnly = self.awaitingFocus = self.hasAudio = NO;
    self.targetChosen = NO;
    self.monitorState = FDMonitorNormal;
    self.lastAction = nil;
    self.process = nil;
    if ([self.model.selectedItem.representedObject[@"priority"] boolValue]) {
        NSString *modelID = self.model.selectedItem.representedObject[@"id"];
        for (NSMenuItem *item in self.model.itemArray) {
            NSDictionary *profile = item.representedObject;
            if ([profile[@"id"] isEqual:modelID] && ![profile[@"priority"] boolValue]) {
                [self.model selectItem:item];
                break;
            }
        }
        [self modelChanged];
    }
    self.command.stringValue = @"";
    if (self.spend.stringValue.length) [self append:self.spend.stringValue from:@"По отчётам RouterAI"];
    self.spend.stringValue = @"";
    self.reportedSpend = 0;
    if (problem.length) [self report:problem];
    [self updateKey];
    [self layoutSession:NO];
    [self showState:self.receivedState ? @"terminated" : @"idle" detail:nil];
    if (self.activityChanged) self.activityChanged(NO);
}

- (void)launch {
    NSString *key = normalizedKey(self.key.stringValue, self.provider);
    BOOL save = key.length && self.remember.state == NSControlStateValueOn;
    if (key.length && !save) {
        [self launchWithKey:key];
        return;
    }
    NSUInteger attempt = self.attempt;
    NSString *provider = self.provider;
    dispatch_async(self.credentialQueue, ^{
        NSString *secret = save ? key : [FDVoiceKeychain loadFor:provider];
        BOOL saved = !save || [FDVoiceKeychain save:secret forProvider:provider];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.attempt != attempt || !self.active) return;
            if (![provider isEqual:self.provider]) {
                [self finish:@"Провайдер изменился. Выберите модель и повторите запуск."];
            } else if (!secret.length) {
                [self finish:@"Не удалось прочитать ключ. Разрешите доступ к Связке ключей или введите ключ заново."];
            } else if (!saved) {
                [self finish:@"Не удалось сохранить ключ. Снимите отметку для разового запуска или проверьте Связку ключей."];
            } else {
                [self launchWithKey:secret];
            }
        });
    });
}

- (NSURL *)executable {
    return [NSBundle.mainBundle.executableURL.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"freedive"];
}

- (void)launchWithKey:(NSString *)key {
    if (!self.active) return;
    NSDictionary *route = self.model.selectedItem.representedObject;
    if (![self.provider isEqual:route[@"provider"]]) {
        [self finish:@"Провайдер изменился. Выберите модель и повторите запуск."];
        return;
    }
    NSString *model = route[@"id"];
    NSString *mode = modeIDs()[self.mode.indexOfSelectedItem];
    __weak FDVoicePanel *weakSelf = self;
    self.process = [[FDVoiceProcess alloc] initWithExecutable:[self executable] event:^(NSDictionary *event) {
        [weakSelf receive:event];
    } ended:^(int status) {
        FDVoicePanel *panel = weakSelf;
        BOOL unexpected = (status || !panel.receivedState) && !panel.stopping && !panel.reported;
        [panel finish:unexpected ? problemText(@"startup") : nil];
    }];
    NSMutableDictionary *request = [@{@"type":@"start", @"key":normalizedKey(key, self.provider), @"model":model,
                                     @"mode":mode, @"text_only":@(self.textOnly), @"priority":@([route[@"priority"] boolValue])} mutableCopy];
    if (!self.textOnly && [self.provider isEqual:@"RouterAI"]) {
        request[@"transcription_model"] = self.transcription.selectedItem.representedObject;
    }
    if (![self.process start:request]) {
        [self finish:problemText(@"startup")];
        return;
    }
    self.key.stringValue = @"";
    self.remember.state = NSControlStateValueOff;
    [NSUserDefaults.standardUserDefaults setObject:model forKey:@"voiceModel"];
    [NSUserDefaults.standardUserDefaults setObject:mode forKey:@"voiceMode"];
    if (request[@"transcription_model"]) {
        [NSUserDefaults.standardUserDefaults setObject:request[@"transcription_model"] forKey:@"voiceTranscription"];
    }
}

- (void)microphoneDenied {
    [self finish:@"Нет доступа к микрофону. Разрешите его для FreeDive в настройках macOS."];
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"Нужен доступ к микрофону";
    alert.informativeText = @"В разделе «Конфиденциальность и безопасность» откройте «Микрофон» и включите FreeDive. Затем повторите запуск.";
    [alert addButtonWithTitle:@"Открыть настройки"];
    [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse reply) {
        if (reply == NSAlertFirstButtonReturn) {
            [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"]];
        }
    }];
}

- (void)authorizeMicrophone {
    NSUInteger attempt = self.attempt;
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if (status == AVAuthorizationStatusAuthorized) {
        [self launch];
    } else if (status == AVAuthorizationStatusNotDetermined) {
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (!self.active || self.attempt != attempt) return;
                if (granted) [self launch];
                else [self microphoneDenied];
            });
        }];
    } else {
        [self microphoneDenied];
    }
}

- (void)start {
    [self beginSession:NO];
}

- (void)startTyping {
    if (!self.startText.hidden) [self beginSession:YES];
}

- (void)beginSession:(BOOL)textOnly {
    if (self.active || !self.prepare || !self.startButton.enabled || self.window.attachedSheet) return;
    [self.window makeFirstResponder:nil];
    NSString *key = normalizedKey(self.key.stringValue, self.provider);
    if (!key.length && ![FDVoiceKeychain hasSavedFor:self.provider]) {
        [self showState:@"idle" detail:[NSString stringWithFormat:@"Сначала введите ключ API %@", self.provider]];
        [self.window makeFirstResponder:self.key];
        return;
    }
    if (key.length > 4096 || (key.length && (![key canBeConvertedToEncoding:NSASCIIStringEncoding] ||
        [key rangeOfCharacterFromSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].location != NSNotFound ||
        [key rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location != NSNotFound))) {
        [self report:@"Проверьте формат ключа. Вставьте только сам ключ без пробелов."];
        return;
    }
    self.active = YES;
    self.textOnly = textOnly;
    self.hasAudio = NO;
    self.receivedState = self.stopping = self.reported = NO;
    NSUInteger attempt = ++self.attempt;
    [self clearHistory];
    self.spend.stringValue = @"";
    self.profile.frame = NSMakeRect(29, 391, 565, 25);
    [self updateProfile:modeIDs()[self.mode.indexOfSelectedItem]];
    [self layoutSession:YES];
    [self showState:@"starting" detail:nil];
    if (self.activityChanged) self.activityChanged(YES);
    self.prepare(^(NSString *problem) {
        if (!self.active || self.attempt != attempt) return;
        if (problem) [self finish:problem];
        else if (self.textOnly) [self launch];
        else [self authorizeMicrophone];
    });
}

- (void)togglePause {
    if (!self.active || !self.pauseButton.enabled) return;
    BOOL resume = [self.state isEqual:@"paused"] || [self.state isEqual:@"editing"];
    NSEvent *event = NSApp.currentEvent;
    if (resume && event && (event.type == NSEventTypeLeftMouseDown || event.type == NSEventTypeKeyDown)
        && event.timestamp <= self.pausedAt) return;
    if (resume && self.monitorState == FDMonitorLost) {
        [self.process send:@{@"type":@"reconnect"}];
        return;
    }
    [self.process send:@{@"type":resume ? @"resume" : @"pause"}];
}

- (void)routeCommand:(NSString *)text to:(NSRunningApplication *)target attempt:(NSUInteger)attempt remaining:(NSUInteger)remaining {
    if (!self.active || self.stopping || self.attempt != attempt) return;
    if (!self.awaitingFocus) return;
    BOOL ready = [self.state isEqual:@"listening"] || [self.state isEqual:@"running"] ||
        (self.textOnly && [self.state isEqual:@"ready"]);
    if (ready && validTarget(target) && [target isEqual:NSWorkspace.sharedWorkspace.frontmostApplication]) {
        self.awaitingFocus = NO;
        [self dispatchCommand:text];
        return;
    }
    if (!ready || !remaining || !validTarget(target)) {
        self.awaitingFocus = NO;
        self.command.enabled = self.sendButton.enabled = ready;
        self.target.enabled = ready;
        [self report:@"Команда не отправлена. Выберите доступное окно приложения или перейдите в него и повторите."];
        return;
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 40 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        [self routeCommand:text to:target attempt:attempt remaining:remaining-1];
    });
}

- (void)dispatchCommand:(NSString *)text {
    self.targetChosen = NO;
    [self append:text from:@"Вы"];
    [self.process send:@{@"type":@"text", @"text":text}];
    self.command.stringValue = @"";
    self.command.enabled = self.sendButton.enabled = YES;
    self.target.enabled = ![self.state isEqual:@"running"];
}

- (void)sendCommand {
    if (!self.active || !self.command.enabled || self.stopping) return;
    NSString *text = [self.command.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!text.length) return;
    NSData *request = [NSJSONSerialization dataWithJSONObject:@{@"type":@"text", @"text":text} options:0 error:NULL];
    if (!request || request.length >= 16*1024 || [text lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 4096) {
        [self report:@"Команда слишком длинная. Сократите её и повторите."];
        return;
    }
    if (!validTarget(self.lastApp)) {
        [self report:@"Выберите приложение в списке над диалогом. Команда осталась в поле ввода."];
        return;
    }
    self.awaitingFocus = YES;
    self.command.enabled = self.sendButton.enabled = self.target.enabled = NO;
    [self.lastApp activateWithOptions:0];
    [self routeCommand:text to:self.lastApp attempt:self.attempt remaining:30];
}

- (void)stop {
    if (!self.active || self.stopping) return;
    if (!self.process) {
        [self finish:nil];
        return;
    }
    self.stopping = YES;
    [self showState:@"stopping" detail:nil];
    self.stopButton.enabled = NO;
    [self.process stop];
}

- (void)close {
    self.spend.stringValue = @"";
    [self stop];
    self.key.stringValue = self.command.stringValue = @"";
    [self clearHistory];
}
@end
