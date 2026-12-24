#import "VoiceProcess.h"
#import <assert.h>
#import <signal.h>
#import <unistd.h>

static NSString *padding(NSUInteger count) {
    return [@"" stringByPaddingToLength:count withString:@"x" startingAtIndex:0];
}

static NSString *commandText(void) {
    return [@"Открой окно\n" stringByAppendingString:padding(12000)];
}

static NSDictionary *readObject(void) {
    char *bytes = NULL;
    size_t size = 0;
    ssize_t count = getline(&bytes, &size, stdin);
    if (count < 1 || bytes[count - 1] != '\n') {
        free(bytes);
        return nil;
    }
    NSData *line = [NSData dataWithBytesNoCopy:bytes length:(NSUInteger)count freeWhenDone:YES];
    return [NSJSONSerialization JSONObjectWithData:line options:0 error:NULL];
}

static void writeText(NSString *text) {
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    assert(fwrite(data.bytes, 1, data.length, stdout) == data.length);
    assert(fflush(stdout) == 0);
}

static NSString *sizedEvent(NSUInteger length) {
    NSString *format = @"{\"type\":\"text\",\"text\":\"%@\"}\n";
    return [NSString stringWithFormat:format, padding(length - (format.length - 3))];
}

// Этот же исполняемый файл изображает дочерний процесс, без доступа к устройствам и сети.
static int studio(void) {
    alarm(8);
    if (getenv("FD_STUB_SENTINEL")) return 21;
    NSDictionary *request = readObject();
    NSString *mode = request[@"mode"];
    if (request.count != 4 || ![request[@"key"] isEqual:@"local-test-value"] ||
        ![request[@"type"] isEqual:@"start"] || ![request[@"model"] isEqual:@"test"]) return 22;
    if ([mode isEqual:@"roundtrip"]) {
        writeText(@"{\"type\":\"state\",\"state\":\"listening\"}\n{\"type\":\"transcript\",\"text\":\"");
        putchar(0xd0);
        fflush(stdout);
        usleep(30000);
        putchar(0xaf);
        writeText(@"\"}\n");
        if (![readObject() isEqual:@{@"type":@"pause"}]) return 23;
        if (![readObject() isEqual:@{@"type":@"resume"}]) return 24;
        if (![readObject() isEqual:@{@"type":@"text", @"text":commandText()}]) return 25;
        if (![readObject() isEqual:@{@"type":@"stop"}] || getchar() != EOF) return 26;
        writeText([@"{\"type\":\"error\",\"code\":\"test\"}\n" stringByAppendingString:sizedEvent(65536)]);
        return 0;
    }
    if ([mode isEqual:@"released"]) {
        return [readObject() isEqual:@{@"type":@"stop"}] && getchar() == EOF ? 0 : 27;
    }
    if ([mode isEqual:@"drain"]) {
        for (int i = 0; i < 500; ++i) printf("{\"type\":\"state\",\"state\":\"ready\",\"index\":%d}\n", i);
        return 7;
    }
    if ([mode isEqual:@"broken"] || [mode isEqual:@"blocked"]) {
        if ([mode isEqual:@"broken"]) close(STDIN_FILENO);
        else signal(SIGTERM, SIG_IGN);
        writeText(@"{\"type\":\"state\",\"state\":\"listening\"}\n");
        for (;;) pause();
    }
    if ([mode isEqual:@"truncated"]) {
        writeText(@"{\"type\":\"state\",\"state\":\"ready\"}");
        return 0;
    }
    if ([mode isEqual:@"large"]) writeText(sizedEvent(65537));
    else if ([mode isEqual:@"unknown"]) writeText(@"{\"type\":\"settings\"}\n");
    else if ([mode isEqual:@"wrong-field"]) writeText(@"{\"type\":\"text\",\"text\":42}\n");
    else if ([mode isEqual:@"negative"]) writeText(@"{\"type\":\"spend\",\"reported_router_microrub\":-1}\n");
    else if ([mode isEqual:@"boolean"]) writeText(@"{\"type\":\"spend\",\"reported_router_microrub\":true}\n");
    else if ([mode isEqual:@"fraction"]) writeText(@"{\"type\":\"spend\",\"reported_router_microrub\":0.5}\n");
    else writeText(@"not-json\n");
    writeText(@"{\"type\":\"state\",\"state\":\"ready\"}\n");
    for (;;) pause();
}

static void spin(double seconds) {
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]];
}

static void run(NSURL *exe, NSString *mode, int expected, NSUInteger count) {
    __block NSUInteger ended = 0;
    __block __weak FDVoiceProcess *active = nil;
    NSMutableArray *events = [NSMutableArray array];
    FDVoiceProcess *session __attribute__((objc_precise_lifetime)) =
        [[FDVoiceProcess alloc] initWithExecutable:exe event:^(NSDictionary *event) {
            assert(NSThread.isMainThread && ended == 0);
            if ([mode isEqual:@"drain"]) assert([event[@"index"] unsignedIntegerValue] == events.count);
            [events addObject:event];
            if (events.count != 1) return;
            if ([mode isEqual:@"roundtrip"]) {
                [active send:@{@"type":@"pause", @"key":@"discard"}];
                [active send:@{@"type":@"resume"}];
                [active send:@{@"type":@"text", @"text":commandText()}];
                [active stop];
                [active send:@{@"type":@"stop"}];
                [active send:@{@"type":@"resume"}];
            } else if ([mode isEqual:@"broken"] || [mode isEqual:@"blocked"]) {
                for (int i = 0; i < 5; ++i) [active send:@{@"type":@"text", @"text":commandText()}];
                if ([mode isEqual:@"blocked"]) [active stop];
            }
        } ended:^(int status) {
            assert(NSThread.isMainThread && ended == 0);
            assert(status == expected && events.count == count);
            ended++;
        }];
    active = session;
    [session stop];
    assert(![session start:@{@"key":padding(16384)}]);
    NSDictionary *request = @{@"type":@"start", @"model":@"test", @"mode":mode, @"key":@"local-test-value"};
    assert([session start:request]);
    assert(![session start:@{}]);
    if ([mode isEqual:@"released"]) session = nil;
    NSTimeInterval deadline = NSProcessInfo.processInfo.systemUptime + 6;
    while (!ended && NSProcessInfo.processInfo.systemUptime < deadline) spin(0.01);
    assert(ended == 1);
    [session stop];
    if ([mode isEqual:@"roundtrip"]) {
        assert([events[0][@"state"] isEqual:@"listening"]);
        assert([events[1][@"text"] isEqual:@"Я"]);
        assert([events[2][@"type"] isEqual:@"error"]);
        assert([events[3][@"text"] length] == 65536 - [@"{\"type\":\"text\",\"text\":\"\"}" length]);
    }
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc == 2 && !strcmp(argv[1], "studio")) return studio();
        assert(argc == 1);
        setenv("FD_STUB_SENTINEL", "local-test-value", 1);
        NSURL *exe = [NSURL fileURLWithPath:@(argv[0])];
        FDVoiceProcess *missing = [[FDVoiceProcess alloc] initWithExecutable:[exe URLByAppendingPathComponent:@"missing"]
            event:^(NSDictionary *event) { (void)event; abort(); } ended:^(int status) { (void)status; abort(); }];
        assert(![missing start:@{}]);
        run(exe, @"roundtrip", 0, 4);
        run(exe, @"released", 0, 0);
        run(exe, @"drain", 7, 500);
        run(exe, @"invalid", -1, 0);
        run(exe, @"unknown", -1, 0);
        run(exe, @"wrong-field", -1, 0);
        run(exe, @"negative", -1, 0);
        run(exe, @"boolean", -1, 0);
        run(exe, @"fraction", -1, 0);
        run(exe, @"truncated", -1, 0);
        run(exe, @"large", -1, 0);
        run(exe, @"broken", -1, 1);
        run(exe, @"blocked", -1, 1);
        spin(0.02);
        puts("VoiceProcess OK");
    }
    return 0;
}
