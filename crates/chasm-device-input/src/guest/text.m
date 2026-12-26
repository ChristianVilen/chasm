// Typing any text through a virtual keyboard, and the layouts that decide which
// characters key presses give.
#import "helper.h"

#import <dlfcn.h>
#import <mach/mach_time.h>
#import <objc/runtime.h>

@interface NSObject (VirtualEventService)
- (void)setDispatchQueue:(dispatch_queue_t)queue;
- (void)activate;
- (BOOL)dispatchEvent:(id)event;
- (uint64_t)serviceID;
@end

@interface NSObject (InputModes)
+ (id)sharedInputModeController;
- (NSArray *)activeInputModes;
- (NSString *)hardwareLayout;
- (NSString *)automaticHardwareLayout;
@end

@interface NSObject (Clipboard)
+ (id)generalPasteboard;
- (NSInteger)changeCount;
@end

static NSString *const kText = @"text";
// IOHIDEventCreateUnicodeEvent's name for UTF-16LE.
static const uint32_t kUTF16LE = 1;

static CFTypeRef (*pUnicodeEvent)(CFAllocatorRef, uint64_t, const uint8_t *, uint32_t, uint32_t, uint32_t);

@interface KeyboardProperties : NSObject
@end
@implementation KeyboardProperties
- (id)propertyForKey:(NSString *)key forService:(id)service {
  static NSDictionary *properties;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    properties = @{
      @"PrimaryUsagePage": @1, @"PrimaryUsage": @6,
      @"DeviceUsagePairs": @[@{@"DeviceUsagePage": @1, @"DeviceUsage": @6}],
      @"Transport": @"Virtual", @"Product": @"Chasm keyboard", @"Built-In": @NO,
      @"VendorID": @0, @"ProductID": @0, @"VersionNumber": @0, @"ReportInterval": @8000,
    };
  });
  return properties[key];
}
- (BOOL)setProperty:(id)value forKey:(NSString *)key forService:(id)service { return YES; }
- (id)copyEventMatching:(id)matching forService:(id)service { return nil; }
- (BOOL)setOutputEvent:(id)event forService:(id)service { return YES; }
- (void)notification:(uint32_t)type withProperty:(id)property forService:(id)service {}
@end

static KeyboardProperties *gProperties;
static id gService;

void TextSetUp(void) {
  dlopen("/System/Library/PrivateFrameworks/HID.framework/HID", RTLD_NOW);
  dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_NOW);
  pUnicodeEvent = Symbol(kText, "IOHIDEventCreateUnicodeEvent");
  if (!objc_lookUpClass("HIDVirtualEventService")) Missing(kText, @"HIDVirtualEventService");
}

// Created when first typing: while it exists the device has a hardware
// keyboard attached.
static id Service(void) {
  if (!gService) {
    gProperties = [KeyboardProperties new];
    gService = [objc_lookUpClass("HIDVirtualEventService") new];
    [gService setDelegate:(id)gProperties];
    [gService setDispatchQueue:dispatch_queue_create("chasm.keyboard", DISPATCH_QUEUE_SERIAL)];
    [gService activate];
    // backboardd drops events from a service it hasn't opened yet and
    // announces nothing when it has.
    [NSThread sleepForTimeInterval:0.3];
  }
  return [gService serviceID] ? gService : nil;
}

Reply TextType(NSDictionary *request) {
  NSString *text = request[@"text"];
  NSData *data = [text dataUsingEncoding:NSUTF16LittleEndianStringEncoding];
  if (!pUnicodeEvent || !data) return Failure(@"unavailable", @"unicode keyboard events");
  id service = Service();
  if (!service) return Failure(@"unavailable", @"a virtual keyboard service");
  CFTypeRef event = pUnicodeEvent(NULL, mach_absolute_time(), data.bytes, (uint32_t)data.length, kUTF16LE, 0);
  if (!event) return Failure(@"unavailable", @"a unicode keyboard event");
  BOOL sent = [service dispatchEvent:(__bridge id)event];
  CFRelease(event);
  return sent ? @{} : Failure(@"refused", @"the virtual keyboard took no event");
}

// The hardware layout of each keyboard the user has, as UIKit resolves it. It
// is `Automatic` in the settings unless someone picked one, and which layout
// that means follows from the language and region.
Reply TextLayouts(void) {
  dlopen("/System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore", RTLD_NOW);
  id controller = [objc_lookUpClass("UIKeyboardInputModeController") sharedInputModeController];
  NSMutableArray *layouts = [NSMutableArray array];
  for (id mode in [controller activeInputModes]) {
    NSString *layout = [mode hardwareLayout];
    if ([layout isEqual:@"Automatic"]) layout = [mode automaticHardwareLayout];
    // The emoji keyboard has none.
    if ([layout isKindOfClass:NSString.class]) [layouts addObject:layout];
  }
  return @{@"layouts": layouts};
}

// How many times the clipboard was set. Asking for more than that has the
// system ask the user whether this process may paste.
Reply TextCopies(void) {
  dlopen("/System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore", RTLD_NOW);
  id clipboard = [objc_lookUpClass("UIPasteboard") generalPasteboard];
  if (!clipboard) return Failure(@"unavailable", @"UIPasteboard");
  return @{@"copies": @([clipboard changeCount])};
}
