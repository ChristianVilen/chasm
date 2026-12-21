// Sends mouse events through a window that is never shown to a ChasmBrowser
// in it, and checks what the page hears and which native menus would open.
// `native.rs` builds and runs it as a process of its own, whose main thread
// AppKit needs.
#include "WebView.m"
#import <objc/runtime.h>

static NSString *const PAGE =
    @"<!doctype html><style>*{margin:0}body>*{position:absolute;left:0;width:300px;height:40px}"
     "</style>"
     "<div id=custom style='top:0'>custom</div>"
     "<a id=link style='top:50px' href='http://localhost/next'>link</a>"
     "<p id=text style='top:100px'>words</p>"
     "<input id=field style='top:150px' value=typed>"
     "<script>window.log=[];"
     "for(const k of ['mousedown','mouseup','click','contextmenu'])"
     "addEventListener(k,e=>{log.push(k+' '+e.button);"
     "if(k=='contextmenu'&&e.target.id=='custom')e.preventDefault()},true)</script>";

static int failures;
// What each native menu that would have opened held, after the view had its
// say.
static NSMutableArray<NSArray<NSString *> *> *menus;

static void check(NSString *what, id got, id want) {
    if ([got isEqual:want])
        return;
    failures++;
    fprintf(stderr, "%s:\n  got  %s\n  want %s\n", what.UTF8String, [got description].UTF8String,
            [want description].UTF8String);
}

static void spin(NSTimeInterval seconds) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (end.timeIntervalSinceNow > 0)
        [NSRunLoop.mainRunLoop runMode:NSDefaultRunLoopMode beforeDate:end];
}

static void waitUntil(NSString *what, BOOL (^done)(void)) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:20];
    while (!done()) {
        if (end.timeIntervalSinceNow < 0) {
            fprintf(stderr, "timed out: %s\n", what.UTF8String);
            exit(1);
        }
        spin(0.01);
    }
}

static id run(ChasmBrowser *web, NSString *script) {
    __block id value = nil;
    __block BOOL done = NO;
    [web evaluateJavaScript:script
          completionHandler:^(id result, NSError *error) {
            value = result ?: error;
            done = YES;
          }];
    waitUntil(script, ^{
      return done;
    });
    return value;
}

// GPUI's view, under the page.
@interface Parent : NSView
@property NSUInteger rightPresses;
@end
@implementation Parent
- (BOOL)isFlipped {
    return YES;
}
- (BOOL)acceptsFirstResponder {
    return YES;
}
- (void)rightMouseDown:(NSEvent *)event {
    self.rightPresses++;
}
@end

@implementation NSMenu (Test)
// Stands in for AppKit's, which would track the menu on the screen.
+ (void)test_popUpContextMenu:(NSMenu *)menu withEvent:(NSEvent *)event forView:(NSView *)view {
    [view willOpenMenu:menu withEvent:event];
    NSMutableArray *items = [NSMutableArray new];
    for (NSMenuItem *item in menu.itemArray)
        [items addObject:item.separatorItem ? @"-" : (item.identifier ?: item.title)];
    [menus addObject:items];
    [view didCloseMenu:menu withEvent:event];
}
@end

// Gives the event to the view AppKit would. The window itself drops the
// mouse events of a window that isn't shown.
static void mouse(NSWindow *window, NSEventType type, NSEventModifierFlags flags, CGFloat y) {
    static NSInteger number;
    BOOL down = type == NSEventTypeLeftMouseDown || type == NSEventTypeRightMouseDown;
    NSPoint at = NSMakePoint(20, NSHeight(window.contentView.bounds) - y);
    NSEvent *event = [NSEvent mouseEventWithType:type
                                        location:at
                                   modifierFlags:flags
                                       timestamp:NSProcessInfo.processInfo.systemUptime
                                    windowNumber:window.windowNumber
                                         context:nil
                                     eventNumber:++number
                                      clickCount:1
                                        pressure:down ? 1 : 0];
    NSView *view = [window.contentView hitTest:at];
    if (type == NSEventTypeLeftMouseDown) {
        if (view.acceptsFirstResponder)
            [window makeFirstResponder:view];
        [view mouseDown:event];
    } else if (type == NSEventTypeLeftMouseUp) {
        [view mouseUp:event];
    } else if (type == NSEventTypeRightMouseDown) {
        [view rightMouseDown:event];
    } else {
        [view rightMouseUp:event];
    }
}

static void nothing(void *context, const char *text) {
}
static void took_focus(void *context) {
    (*(int *)context)++;
}
static void no_history(void *context, bool back, bool forward) {
}
static void no_ask(void *context, uint32_t id, int kind, const char *message, const char *initial) {
}
static void no_pick(void *context, uint32_t id, bool multiple, bool directories) {
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSApp.activationPolicy = NSApplicationActivationPolicyProhibited;
        menus = [NSMutableArray new];
        method_exchangeImplementations(
            class_getClassMethod(NSMenu.class, @selector(popUpContextMenu:withEvent:forView:)),
            class_getClassMethod(NSMenu.class,
                                 @selector(test_popUpContextMenu:withEvent:forView:)));

        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 400, 300)
                                                       styleMask:NSWindowStyleMaskBorderless
                                                         backing:NSBackingStoreBuffered
                                                           defer:NO];
        Parent *parent = [[Parent alloc] initWithFrame:NSMakeRect(0, 0, 400, 300)];
        window.contentView = parent;
        int focuses = 0;
        ChasmBrowser *web = (__bridge ChasmBrowser *)chasm_browser_new(
            &focuses, nothing, took_focus, no_history, nothing, no_ask, no_pick, "");
        chasm_browser_show(web, parent, 0, 0, 400, 300);
        [web loadHTMLString:PAGE baseURL:[NSURL URLWithString:@"http://localhost/"]];
        waitUntil(@"the page", ^BOOL {
          return !web.loading;
        });

        // Presses and releases a button 20 pt into the row at `y`, and gives
        // what the page heard once it heard `last`.
        NSString * (^click)(BOOL, NSEventModifierFlags, CGFloat, NSString *) =
            ^(BOOL right, NSEventModifierFlags flags, CGFloat y, NSString *last) {
              [window makeFirstResponder:parent];
              [menus removeAllObjects];
              run(web, @"log.length=0");
              mouse(window, right ? NSEventTypeRightMouseDown : NSEventTypeLeftMouseDown, flags, y);
              mouse(window, right ? NSEventTypeRightMouseUp : NSEventTypeLeftMouseUp, flags, y);
              waitUntil([NSString stringWithFormat:@"%@ at %g", last, y], ^BOOL {
                return [run(web, [NSString stringWithFormat:@"log.includes('%@')", last]) boolValue];
              });
              return (NSString *)run(web, @"log.join()");
            };
        // As a click at `y` opens, once it does.
        NSArray * (^menu)(BOOL, CGFloat) = ^(BOOL right, CGFloat y) {
          click(right, right ? 0 : NSEventModifierFlagControl, y,
                right ? @"contextmenu 2" : @"contextmenu 0");
          waitUntil([NSString stringWithFormat:@"the menu at %g", y], ^BOOL {
            return menus.count > 0;
          });
          return menus.firstObject;
        };
        NSString *left = @"mousedown 0,mouseup 0,click 0";
        const CGFloat custom = 20, link = 70, text = 110, field = 170;

        // The page's own menu, and none of WebKit's.
        check(@"right click", click(YES, 0, custom, @"mouseup 2"),
              @"mousedown 2,contextmenu 2,mouseup 2");
        check(@"keys after a right click", @(chasm_browser_has_focus(web)), @YES);
        check(@"chasm told of the keys", @(focuses), @1);
        check(@"control-click", click(NO, NSEventModifierFlagControl, custom, @"click 0"),
              @"mousedown 0,contextmenu 0,mouseup 0,click 0");
        spin(0.3);
        check(@"menus over the page's own", menus, @[]);
        check(@"left click after", click(NO, 0, custom, @"click 0"), left);

        // WebKit's menu, by either click, has only the clipboard's items.
        for (NSNumber *right in @[ @YES, @NO ]) {
            check(@"link menu", menu(right.boolValue, link), @[ @"WKMenuItemIdentifierCopyLink" ]);
            check(@"text menu", menu(right.boolValue, text), @[ @"WKMenuItemIdentifierCopy" ]);
            check(@"field menu", menu(right.boolValue, field),
                  @[ @"WKMenuItemIdentifierCopy", @"WKMenuItemIdentifierPaste" ]);
            // With nothing left for it to hold, no menu opens at all: AppKit
            // would track an empty one until the next click.
            click(right.boolValue, right.boolValue ? 0 : NSEventModifierFlagControl, 250,
                  right.boolValue ? @"contextmenu 2" : @"contextmenu 0");
            spin(0.3);
            check(@"blank page menus", menus, @[]);
            check(@"left click after a menu", click(NO, 0, custom, @"click 0"), left);
        }

        // A control-click with no menu to open doesn't click either, and the
        // next click does.
        run(web, @"log.length=0");
        mouse(window, NSEventTypeLeftMouseDown, NSEventModifierFlagControl, 250);
        waitUntil(@"the menu declined", ^BOOL {
          return web.menuless;
        });
        mouse(window, NSEventTypeLeftMouseUp, NSEventModifierFlagControl, 250);
        spin(0.3);
        check(@"control-click without a menu", run(web, @"log.join()"),
              @"mousedown 0,contextmenu 0");
        check(@"left click after it", click(NO, 0, custom, @"click 0"), left);

        // A right press while the page holds its keys for chasm leaves them held.
        [window makeFirstResponder:web];
        chasm_browser_hold_keys(web, true);
        mouse(window, NSEventTypeRightMouseDown, 0, custom);
        mouse(window, NSEventTypeRightMouseUp, 0, custom);
        check(@"held keys", @(web.holdingKeys), @YES);
        chasm_browser_hold_keys(web, false);

        // Under a floating layer the press is GPUI's, and beside it the page's.
        const float hole[] = {0, 0, 300, 40, 0};
        chasm_browser_holes(web, hole, 1);
        [window makeFirstResponder:parent];
        run(web, @"log.length=0");
        mouse(window, NSEventTypeRightMouseDown, 0, custom);
        mouse(window, NSEventTypeRightMouseUp, 0, custom);
        spin(0.3);
        check(@"presses on the layer", @(parent.rightPresses), @1);
        check(@"page under the layer", run(web, @"log.join()"), @"");
        check(@"keys under the layer", @(chasm_browser_has_focus(web)), @NO);
        check(@"menu beside the layer", menu(YES, link), @[ @"WKMenuItemIdentifierCopyLink" ]);
        return failures ? 1 : 0;
    }
}
