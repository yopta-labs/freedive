#import <AppKit/AppKit.h>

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
