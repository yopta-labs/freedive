#import "VoiceProcess.h"
#import <fcntl.h>
#import <signal.h>
#import <unistd.h>

static const NSUInteger FDRequestLimit = 16 * 1024;
static const NSUInteger FDResponseLimit = 64 * 1024;

static NSData *FDLine(NSDictionary *object) {
    if (![object isKindOfClass:NSDictionary.class] || ![NSJSONSerialization isValidJSONObject:object]) return nil;
    NSMutableData *data = [[NSJSONSerialization dataWithJSONObject:object options:0 error:NULL] mutableCopy];
    if (!data || data.length >= FDRequestLimit) return nil;
    [data appendBytes:"\n" length:1];
    return data;
}

static NSDictionary *FDEnvironment(void) {
    NSDictionary *source = NSProcessInfo.processInfo.environment;
    NSMutableDictionary *environment = [NSMutableDictionary dictionary];
    for (NSString *name in @[@"HOME", @"USER", @"LOGNAME", @"TMPDIR", @"PATH", @"LANG", @"LC_ALL",
                             @"LC_CTYPE", @"CFFIXED_USER_HOME", @"__CF_USER_TEXT_ENCODING"]) {
        if (source[name]) environment[name] = source[name];
    }
    return environment;
}

// Очередь владеет каналами до завершения процесса и чтения последнего ответа.
@interface FDVoiceSession : NSObject
@property(copy) void (^event)(NSDictionary *);
@property(copy) void (^ended)(int);
- (BOOL)launch:(NSURL *)executable settings:(NSData *)settings;
- (void)enqueue:(NSData *)line stop:(BOOL)stop;
@end

@implementation FDVoiceSession {
    dispatch_queue_t _io;
    dispatch_source_t _reader, _writer;
    NSTask *_task;
    NSMutableData *_incoming, *_outgoing;
    BOOL _writing, _stopping, _failed;
    int _status;
}

- (void)finishIfReady {
    if (_task || _reader || !_ended) return;
    void (^ended)(int) = _ended;
    int status = _failed ? -1 : _status;
    _event = nil;
    _ended = nil;
    dispatch_async(dispatch_get_main_queue(), ^{ ended(status); });
}

- (void)closeInput {
    if (!_writer) return;
    dispatch_source_cancel(_writer);
    if (!_writing) dispatch_resume(_writer);
    _writer = nil;
    _outgoing = nil;
}

- (void)closeOutput {
    if (!_reader) return;
    dispatch_source_cancel(_reader);
    _reader = nil;
    [self finishIfReady];
}

- (void)beginShutdown {
    if (_stopping) return;
    _stopping = YES;
    __weak FDVoiceSession *weakSelf = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), _io, ^{
        FDVoiceSession *session = weakSelf;
        if (!session || !session->_task.running) return;
        session->_failed = YES;
        [session closeInput];
        pid_t pid = session->_task.processIdentifier;
        if (pid > 0) kill(pid, SIGKILL);
    });
}

- (void)fail {
    _failed = YES;
    [self beginShutdown];
    [self closeInput];
    if (_task.running) [_task terminate];
}

- (void)exited:(NSTask *)task {
    _status = task.terminationReason == NSTaskTerminationReasonExit ? task.terminationStatus : -1;
    _task = nil;
    [self closeInput];
    [self finishIfReady];
    if (!_reader) return;
    // Унаследованный другим процессом дескриптор не должен задержать завершение навсегда.
    __weak FDVoiceSession *weakSelf = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), _io, ^{
        FDVoiceSession *session = weakSelf;
        if (!session || !session->_reader) return;
        session->_failed = YES;
        [session closeOutput];
    });
}

- (BOOL)consume:(const char *)bytes length:(NSUInteger)length {
    while (length) {
        const char *newline = memchr(bytes, '\n', length);
        NSUInteger count = newline ? (NSUInteger)(newline - bytes) : length;
        if (_incoming.length + count > FDResponseLimit || memchr(bytes, '\0', count)) return NO;
        [_incoming appendBytes:bytes length:count];
        if (!newline) return YES;
        id event = [NSJSONSerialization JSONObjectWithData:_incoming options:0 error:NULL];
        if (![event isKindOfClass:NSDictionary.class]) return NO;
        id type = event[@"type"];
        NSString *field = nil;
        if ([type isEqual:@"state"]) field = @"state";
        else if ([type isEqual:@"error"]) field = @"code";
        else if ([type isEqual:@"text"] || [type isEqual:@"transcript"]) field = @"text";
        else if ([type isEqual:@"action"]) field = @"name";
        else if ([type isEqual:@"outcome"]) {
            field = @"outcome";
            if (![event[@"acted"] isKindOfClass:NSNumber.class] || ![event[@"answered"] isKindOfClass:NSNumber.class]) return NO;
            id reason = event[@"failure"];
            if (reason && reason != NSNull.null && ![reason isKindOfClass:NSDictionary.class]) return NO;
        } else if ([type isEqual:@"spend"]) {
            id cost = event[@"reported_router_microrub"];
            if (![cost isKindOfClass:NSNumber.class] || CFGetTypeID((__bridge CFTypeRef)cost) == CFBooleanGetTypeID() ||
                [cost doubleValue] < 0 || ![cost isEqualToNumber:@([cost unsignedLongLongValue])]) return NO;
        } else if ([type isEqual:@"level"]) {
            id level = event[@"value"];
            if (![level isKindOfClass:NSNumber.class] || [level doubleValue] < 0 || [level doubleValue] > 100) return NO;
        } else if (![@[@"hearing", @"recognizing", @"speech_empty", @"speech_timeout",
                       @"monitor_waiting", @"monitor_restored", @"monitor_failed"] containsObject:type]) return NO;
        if (field && ![event[field] isKindOfClass:NSString.class]) return NO;
        void (^deliver)(NSDictionary *) = _event;
        dispatch_async(dispatch_get_main_queue(), ^{ deliver(event); });
        _incoming.length = 0;
        bytes += count + 1;
        length -= count + 1;
    }
    return YES;
}

- (void)readOutput:(int)fd {
    if (!_reader) return;
    char buffer[8192];
    ssize_t count = read(fd, buffer, sizeof(buffer));
    if (count < 0 && (errno == EAGAIN || errno == EINTR)) return;
    if (count > 0 && [self consume:buffer length:(NSUInteger)count]) return;
    if (count != 0 || _incoming.length != 0) {
        [self fail];
    } else {
        [self beginShutdown];
        [self closeInput];
    }
    [self closeOutput];
}

- (void)writeInput:(int)fd {
    if (!_writer || !_outgoing.length) return;
    ssize_t count = write(fd, _outgoing.bytes, _outgoing.length);
    if (count < 0 && (errno == EAGAIN || errno == EINTR)) return;
    if (count <= 0) {
        [self fail];
        return;
    }
    [_outgoing replaceBytesInRange:NSMakeRange(0, (NSUInteger)count) withBytes:NULL length:0];
    if (_outgoing.length) return;
    if (_stopping) {
        [self closeInput];
    } else {
        dispatch_suspend(_writer);
        _writing = NO;
    }
}

- (void)enqueue:(NSData *)line stop:(BOOL)stop {
    dispatch_async(_io, ^{
        if (self->_stopping || !self->_writer) return;
        if (!line || self->_outgoing.length + line.length > 4 * FDRequestLimit) {
            [self fail];
            return;
        }
        if (stop) [self beginShutdown];
        [self->_outgoing appendData:line];
        if (!self->_writing) {
            self->_writing = YES;
            dispatch_resume(self->_writer);
        }
    });
}

- (BOOL)launch:(NSURL *)executable settings:(NSData *)settings {
    _io = dispatch_queue_create("freedive.studio.io", DISPATCH_QUEUE_SERIAL);
    NSPipe *input = [NSPipe pipe], *output = [NSPipe pipe];
    NSFileHandle *inHandle = input.fileHandleForWriting, *outHandle = output.fileHandleForReading;
    int inFD = inHandle.fileDescriptor, outFD = outHandle.fileDescriptor;
    if (fcntl(inFD, F_SETNOSIGPIPE, 1) < 0 || fcntl(inFD, F_SETFL, O_NONBLOCK) < 0 ||
        fcntl(outFD, F_SETFL, O_NONBLOCK) < 0) return NO;

    NSTask *task = [NSTask new];
    task.executableURL = executable;
    task.arguments = @[@"studio"];
    task.environment = FDEnvironment();
    task.standardInput = input;
    task.standardOutput = output;
    task.standardError = NSFileHandle.fileHandleWithNullDevice;
    task.terminationHandler = ^(NSTask *done) {
        dispatch_async(self->_io, ^{ [self exited:done]; });
    };

    __block BOOL launched = NO;
    dispatch_sync(_io, ^{
        launched = [task launchAndReturnError:NULL];
        if (!launched) return;
        self->_task = task;
        self->_incoming = [NSMutableData data];
        self->_outgoing = [settings mutableCopy];
        self->_reader = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, outFD, 0, self->_io);
        self->_writer = dispatch_source_create(DISPATCH_SOURCE_TYPE_WRITE, inFD, 0, self->_io);
        dispatch_source_set_event_handler(self->_reader, ^{ [self readOutput:outFD]; });
        dispatch_source_set_event_handler(self->_writer, ^{ [self writeInput:inFD]; });
        dispatch_source_set_cancel_handler(self->_reader, ^{ [outHandle closeFile]; });
        dispatch_source_set_cancel_handler(self->_writer, ^{ [inHandle closeFile]; });
        self->_writing = YES;
        dispatch_resume(self->_reader);
        dispatch_resume(self->_writer);
    });
    return launched;
}
@end

@implementation FDVoiceProcess {
    NSURL *_executable;
    FDVoiceSession *_session;
    BOOL _started;
}

- (instancetype)initWithExecutable:(NSURL *)exe
                             event:(void (^)(NSDictionary *))event
                             ended:(void (^)(int))ended {
    if ((self = [super init])) {
        _executable = [exe copy];
        _session = [FDVoiceSession new];
        _session.event = event;
        _session.ended = ended;
    }
    return self;
}

- (BOOL)start:(NSDictionary *)settings {
    if (_started || !_executable.isFileURL) return NO;
    NSData *line = FDLine(settings);
    _started = line && [_session launch:_executable settings:line];
    return _started;
}

- (void)send:(NSDictionary *)command {
    if (!_started || ![command isKindOfClass:NSDictionary.class]) return;
    id type = command[@"type"];
    if ([type isEqual:@"stop"]) {
        [self stop];
    } else if ([type isEqual:@"pause"] || [type isEqual:@"resume"] || [type isEqual:@"reconnect"]) {
        [_session enqueue:FDLine(@{@"type":type}) stop:NO];
    } else if ([type isEqual:@"text"] && [command[@"text"] isKindOfClass:NSString.class]) {
        [_session enqueue:FDLine(@{@"type":@"text", @"text":command[@"text"]}) stop:NO];
    }
}

- (void)stop {
    if (_started) [_session enqueue:FDLine(@{@"type":@"stop"}) stop:YES];
}

- (void)dealloc {
    [self stop];
}
@end
