#import <Foundation/Foundation.h>
#import <Vision/Vision.h>
#include <stddef.h>
#include <string.h>

// Размер сверяется на границе с RawLabel в screen_labels.rs.
typedef struct {
    double x, y;
    float confidence;
    size_t length;
    uint8_t text[96];
} FDVisionLabel;

_Static_assert(sizeof(FDVisionLabel) == 128 && offsetof(FDVisionLabel, confidence) == 16 &&
               offsetof(FDVisionLabel, length) == 24 && offsetof(FDVisionLabel, text) == 32,
               "FDVisionLabel layout must match RawLabel");

size_t fd_recognize_labels(const uint8_t *jpeg, size_t length, FDVisionLabel *labels,
                           size_t capacity, size_t stride, int64_t timeout_ns) {
    if (!jpeg || !length || !labels || !capacity || stride != sizeof(FDVisionLabel) || timeout_ns <= 0) {
        return 0;
    }
    @autoreleasepool {
        @try {
            dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, timeout_ns);
            VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            request.usesLanguageCorrection = YES;
            request.recognitionLanguages = @[@"en-US"];
            if (@available(macOS 12.0, *)) {
                if ([[request supportedRecognitionLanguagesAndReturnError:NULL] containsObject:@"ru-RU"]) {
                    request.recognitionLanguages = @[@"ru-RU", @"en-US"];
                }
            }

            // Таймер не удерживает ни запрос, ни содержимое кадра.
            __weak VNRecognizeTextRequest *active = request;
            dispatch_after(deadline, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
                [active cancel];
            });
            NSData *image = [NSData dataWithBytes:jpeg length:length];
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc]
                initWithData:image orientation:kCGImagePropertyOrientationUp options:@{}];
            if (![handler performRequests:@[request] error:NULL]) return 0;

            size_t count = 0;
            // Сначала заполняем буфер уверенными метками независимо от порядка на экране.
            for (int pass = 0; pass < 2; ++pass) {
                for (VNRecognizedTextObservation *observation in request.results) {
                    VNRecognizedText *candidate = [observation topCandidates:1].firstObject;
                    float confidence = candidate.confidence;
                    if (!(confidence >= 0.5f && confidence <= 1.0f)) continue;
                    if ((confidence <= 0.6f) != (pass == 1)) continue;
                    NSString *text = candidate.string;
                    size_t bytes = [text lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
                    if (!bytes || bytes > sizeof(labels[count].text)) continue;
                    const char *utf8 = text.UTF8String;
                    if (!utf8) continue;
                    FDVisionLabel *label = &labels[count++];
                    label->x = CGRectGetMidX(observation.boundingBox);
                    label->y = 1.0 - CGRectGetMidY(observation.boundingBox);
                    label->confidence = confidence;
                    label->length = bytes;
                    memcpy(label->text, utf8, bytes);
                    if (count == capacity) return count;
                }
            }
            return count;
        } @catch (NSException *exception) {
            return 0;
        }
    }
}
