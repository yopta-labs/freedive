#import "VoiceKeychain.h"
#import <Security/Security.h>
#import <assert.h>

static NSMutableDictionary<NSString *, NSData *> *items;
static NSMutableSet<NSString *> *markers;
static NSUInteger calls;
static BOOL denied;

@interface FDTestDefaults : NSObject
@end
@implementation FDTestDefaults
+ (instancetype)standardUserDefaults { return [self new]; }
- (BOOL)boolForKey:(NSString *)name { return [markers containsObject:name]; }
- (void)setBool:(BOOL)value forKey:(NSString *)name {
    assert(value);
    [markers addObject:name];
}
- (void)removeObjectForKey:(NSString *)name { [markers removeObject:name]; }
@end

static NSString *account(NSDictionary *query) {
    calls++;
    assert([query[(__bridge id)kSecClass] isEqual:(__bridge id)kSecClassGenericPassword]);
    assert([query[(__bridge id)kSecAttrService] isEqual:@"org.yopta-labs.freedive.voice"]);
    assert([query[(__bridge id)kSecAttrSynchronizable] isEqual:@NO]);
    NSString *name = query[(__bridge id)kSecAttrAccount];
    assert([name isEqual:@"OpenAI"] || [name isEqual:@"Google"] || [name isEqual:@"RouterAI"]);
    return name;
}

static OSStatus fakeAdd(CFDictionaryRef attributes, CFTypeRef *result) {
    NSDictionary *query = (__bridge NSDictionary *)attributes;
    NSString *name = account(query);
    assert(!result && query.count == 5);
    if (items[name]) return errSecDuplicateItem;
    if (denied) return errSecAuthFailed;
    items[name] = query[(__bridge id)kSecValueData];
    return errSecSuccess;
}

static OSStatus fakeUpdate(CFDictionaryRef attributes, CFDictionaryRef changes) {
    NSDictionary *query = (__bridge NSDictionary *)attributes;
    NSDictionary *value = (__bridge NSDictionary *)changes;
    NSString *name = account(query);
    assert(query.count == 4 && value.count == 1 && items[name]);
    if (denied) return errSecAuthFailed;
    items[name] = value[(__bridge id)kSecValueData];
    return errSecSuccess;
}

static OSStatus fakeCopy(CFDictionaryRef attributes, CFTypeRef *result) {
    NSDictionary *query = (__bridge NSDictionary *)attributes;
    NSString *name = account(query);
    assert([query[(__bridge id)kSecReturnData] isEqual:@YES]);
    assert([query[(__bridge id)kSecMatchLimit] isEqual:(__bridge id)kSecMatchLimitOne]);
    if (denied) return errSecAuthFailed;
    if (!items[name]) return errSecItemNotFound;
    *result = CFBridgingRetain(items[name]);
    return errSecSuccess;
}

static OSStatus fakeDelete(CFDictionaryRef attributes) {
    NSString *name = account((__bridge NSDictionary *)attributes);
    if (denied) return errSecAuthFailed;
    if (!items[name]) return errSecItemNotFound;
    [items removeObjectForKey:name];
    return errSecSuccess;
}

// Подменяем все обращения к Связке ключей и пользовательским настройкам.
#define NSUserDefaults FDTestDefaults
#define SecItemAdd fakeAdd
#define SecItemUpdate fakeUpdate
#define SecItemCopyMatching fakeCopy
#define SecItemDelete fakeDelete
#import "VoiceKeychain.m"

int main(void) {
    @autoreleasepool {
        items = [NSMutableDictionary dictionary];
        markers = [NSMutableSet set];
        assert(![FDVoiceKeychain hasSavedFor:@"OpenAI"]);
        assert(![FDVoiceKeychain loadFor:@"other"]);
        assert(![FDVoiceKeychain forget:@"other"]);
        assert(![FDVoiceKeychain save:@"demo" forProvider:@"other"]);
        assert(![FDVoiceKeychain save:@"  " forProvider:@"OpenAI"]);
        assert(![FDVoiceKeychain save:@"a\nb" forProvider:@"Google"]);
        assert(calls == 0);

        assert([FDVoiceKeychain save:@"first" forProvider:@"OpenAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"OpenAI"]);
        assert(![FDVoiceKeychain hasSavedFor:@"Google"]);
        assert(calls == 1);
        assert([FDVoiceKeychain save:@"second" forProvider:@"Google"]);
        assert(![FDVoiceKeychain hasSavedFor:@"RouterAI"]);
        assert([FDVoiceKeychain save:@"third" forProvider:@"RouterAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"RouterAI"]);
        assert(calls == 3 && items.count == 3 && markers.count == 3);
        assert([[FDVoiceKeychain loadFor:@"RouterAI"] isEqual:@"third"]);
        assert([FDVoiceKeychain save:@"updated" forProvider:@"RouterAI"]);
        assert([FDVoiceKeychain save:@" replacement\n" forProvider:@"OpenAI"]);
        denied = YES;
        assert(![FDVoiceKeychain loadFor:@"OpenAI"]);
        assert(![FDVoiceKeychain save:@"denied" forProvider:@"OpenAI"]);
        assert(![FDVoiceKeychain forget:@"OpenAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"OpenAI"]);
        denied = NO;
        assert([[FDVoiceKeychain loadFor:@"OpenAI"] isEqual:@"replacement"]);
        assert([[FDVoiceKeychain loadFor:@"Google"] isEqual:@"second"]);
        assert([[FDVoiceKeychain loadFor:@"RouterAI"] isEqual:@"updated"]);
        assert([FDVoiceKeychain save:@"new-google" forProvider:@"Google"]);
        assert([[FDVoiceKeychain loadFor:@"RouterAI"] isEqual:@"updated"]);

        assert([FDVoiceKeychain forget:@"RouterAI"]);
        assert(![FDVoiceKeychain hasSavedFor:@"RouterAI"]);
        assert(![FDVoiceKeychain loadFor:@"RouterAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"OpenAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"Google"]);
        assert([[FDVoiceKeychain loadFor:@"OpenAI"] isEqual:@"replacement"]);
        assert([[FDVoiceKeychain loadFor:@"Google"] isEqual:@"new-google"]);

        assert([FDVoiceKeychain save:@"renewed" forProvider:@"RouterAI"]);
        assert([FDVoiceKeychain forget:@"OpenAI"]);
        assert([FDVoiceKeychain forget:@"OpenAI"]);
        assert(![FDVoiceKeychain hasSavedFor:@"OpenAI"]);
        assert([FDVoiceKeychain hasSavedFor:@"Google"]);
        [items removeObjectForKey:@"Google"];
        assert(![FDVoiceKeychain loadFor:@"Google"]);
        assert(![FDVoiceKeychain hasSavedFor:@"Google"]);
        assert([FDVoiceKeychain hasSavedFor:@"RouterAI"]);
        assert([[FDVoiceKeychain loadFor:@"RouterAI"] isEqual:@"renewed"]);
        assert([FDVoiceKeychain forget:@"RouterAI"]);
        assert(!items.count && !markers.count);
    }
    return 0;
}
