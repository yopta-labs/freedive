#import "VoiceKeychain.h"
#import <Security/Security.h>

static NSString *FDVoiceMarker(NSString *provider) {
    if ([provider isEqual:@"OpenAI"]) return @"FDVoiceHasOpenAIKey";
    if ([provider isEqual:@"Google"]) return @"FDVoiceHasGoogleKey";
    if ([provider isEqual:@"RouterAI"]) return @"FDVoiceHasRouterAIKey";
    return nil;
}

static NSMutableDictionary *FDVoiceQuery(NSString *provider) {
    return [@{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: @"org.yopta-labs.freedive.voice",
        (__bridge id)kSecAttrAccount: provider,
        (__bridge id)kSecAttrSynchronizable: @NO
    } mutableCopy];
}

@implementation FDVoiceKeychain

+ (BOOL)hasSavedFor:(NSString *)provider {
    NSString *marker = FDVoiceMarker(provider);
    return marker && [NSUserDefaults.standardUserDefaults boolForKey:marker];
}

+ (NSString *)loadFor:(NSString *)provider {
    NSString *marker = FDVoiceMarker(provider);
    if (!marker) return nil;
    NSMutableDictionary *query = FDVoiceQuery(provider);
    query[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
    query[(__bridge id)kSecReturnData] = @YES;
    CFTypeRef result = NULL;
    OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
    NSData *data = CFBridgingRelease(result);
    if (status == errSecItemNotFound) [NSUserDefaults.standardUserDefaults removeObjectForKey:marker];
    if (status != errSecSuccess || !data.length) return nil;
    NSString *key = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (key) [NSUserDefaults.standardUserDefaults setBool:YES forKey:marker];
    return key;
}

+ (BOOL)save:(NSString *)key forProvider:(NSString *)provider {
    NSString *marker = FDVoiceMarker(provider);
    if (!marker) return NO;
    key = [key stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!key.length || [key rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location != NSNotFound)
        return NO;
    NSData *data = [key dataUsingEncoding:NSUTF8StringEncoding];
    if (!data) return NO;
    NSDictionary *query = FDVoiceQuery(provider);
    NSDictionary *value = @{(__bridge id)kSecValueData: data};
    NSMutableDictionary *item = [query mutableCopy];
    [item addEntriesFromDictionary:value];
    OSStatus status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
    if (status == errSecDuplicateItem) {
        status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)value);
    }
    if (status != errSecSuccess) return NO;
    [NSUserDefaults.standardUserDefaults setBool:YES forKey:marker];
    return YES;
}

+ (BOOL)forget:(NSString *)provider {
    NSString *marker = FDVoiceMarker(provider);
    if (!marker) return NO;
    OSStatus status = SecItemDelete((__bridge CFDictionaryRef)FDVoiceQuery(provider));
    if (status != errSecSuccess && status != errSecItemNotFound) return NO;
    [NSUserDefaults.standardUserDefaults removeObjectForKey:marker];
    return YES;
}

@end
