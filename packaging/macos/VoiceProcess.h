#import <Foundation/Foundation.h>

// Один сеанс на экземпляр. Методы и обработчики вызываются на главном потоке.
@interface FDVoiceProcess : NSObject
- (instancetype)initWithExecutable:(NSURL *)exe
                             event:(void (^)(NSDictionary *event))event
                             ended:(void (^)(int status))ended;
- (BOOL)start:(NSDictionary *)settings;
- (void)send:(NSDictionary *)command;
- (void)stop;
@end
