#import <AppKit/AppKit.h>

@interface FDVoicePanel : NSView
@property(nonatomic, readonly) BOOL active;
@property(nonatomic, readonly) BOOL needsInputAccess;
@property(nonatomic, copy) void (^prepare)(void (^done)(NSString *problem));
@property(nonatomic, copy) void (^activityChanged)(BOOL active);
- (void)stop;
- (void)close;
@end
