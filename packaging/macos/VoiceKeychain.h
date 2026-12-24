#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

@interface FDVoiceKeychain : NSObject
+ (nullable NSString *)loadFor:(NSString *)provider;
+ (BOOL)save:(NSString *)key forProvider:(NSString *)provider;
+ (BOOL)forget:(NSString *)provider;
// Для начального экрана используем только локальную отметку о сохранении.
+ (BOOL)hasSavedFor:(NSString *)provider;
@end

NS_ASSUME_NONNULL_END
