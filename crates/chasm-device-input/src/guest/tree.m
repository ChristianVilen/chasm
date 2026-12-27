// The accessibility tree of the frontmost app, read the way XCTest reads it.
//
// Adapted from Meta's idb (SimulatorFrameworkBridge), MIT licence, Copyright
// (c) Meta Platforms, Inc. and affiliates; see THIRD_PARTY_LICENSES.
#import "helper.h"

#import <dlfcn.h>
#import <objc/runtime.h>
#import <sys/param.h>

// From libproc.h, which the simulator's SDK lacks.
extern int proc_pidpath(int pid, void *buffer, uint32_t size);

@interface NSObject (AccessibilityRuntime)
+ (id)elementWithProcessIdentifier:(pid_t)pid;
- (void *)AXUIElement;
- (id)initForRemoteAccess;
- (id)userTestingSnapshotForElement:(id)element options:(NSDictionary *)options error:(NSError **)error;
+ (id)primaryApp;
+ (id)systemApplication;
+ (id)uiApplicationWithPid:(pid_t)pid;
+ (id)elementWithUIElement:(id)element;
- (pid_t)pid;
- (id)firstResponder;
- (unsigned long long)traits;
+ (id)sharedInstance;
- (void)setAutomationEnabled:(BOOL)enabled;
@end

static NSString *const kTree = @"tree";

// AXValueGetType's answers for a CGPoint and a CGRect.
static const uint32_t kPointValue = 1;
static const uint32_t kRectValue = 3;
// The attribute number AXUIElementSetAttributeValue takes for a value.
static const uint32_t kValueAttribute = 0x7d6;
// How long the accessibility server of an unresponsive app holds up one call.
static const float kMessagingTimeout = 5;
// The server refuses a request that would answer with more levels than it can
// serialize, about 62. Deeper parts are read from their own root.
static const NSUInteger kLevels = 60;
static const NSUInteger kMaximumReads = 64;
static const NSUInteger kMaximumNodes = 10000;
static const NSInteger kErrorIllegalArgument = -25201;

static NSDictionary *(*pDefaults)(void);
static NSArray *(*pNumbers)(NSArray *);
static uint32_t (*pValueType)(const void *);
static Boolean (*pValueGet)(const void *, uint32_t, void *);
static int32_t (*pSetValue)(void *, uint32_t, const void *);
static void *(*pSystemWide)(void);
static int32_t (*pTimeout)(void *, float);
static int32_t (*pGetPid)(const void *, pid_t *);

static id gFramework;
// Numbers an element for the host. AXUIElement equality compares the process
// and the element's identity in it, so one element keeps its number for as
// long as this process runs.
static NSMutableDictionary<NSNumber *, id> *gElements;
static CFMutableDictionaryRef gNumbers;
static NSUInteger gNextNumber = 1;
// The app last read, and the processes that drew parts of its screen, such as
// Safari's sheet.
static pid_t gHost;
static NSOrderedSet<NSNumber *> *gDrawers;

// The key each attribute has in a reply, and XCTest's name for it.
static NSArray<NSArray<NSString *> *> *Attributes(void) {
  return @[
    @[@"class", @"ElementType"],
    @[@"base", @"ElementBaseType"],
    @[@"label", @"Label"],
    @[@"value", @"Value"],
    @[@"placeholder", @"PlaceholderValue"],
    @[@"id", @"Identifier"],
    @[@"frame", @"Frame"],
    @[@"type", @"AutomationType"],
    @[@"traits", @"Traits"],
    @[@"point", @"CenterPoint"],
  ];
}

static Class NeededClass(const char *name) {
  Class found = objc_lookUpClass(name);
  if (!found) Missing(kTree, @(name));
  return found;
}

void TreeSetUp(void) {
  dlopen("/System/Library/PrivateFrameworks/AXRuntime.framework/AXRuntime", RTLD_NOW);
  dlopen("/System/Library/PrivateFrameworks/AccessibilityUtilities.framework/AccessibilityUtilities", RTLD_NOW);
  dlopen("/Developer/Library/PrivateFrameworks/XCTAutomationSupport.framework/XCTAutomationSupport", RTLD_NOW);
  pDefaults = Symbol(kTree, "XCTDefaultSnapshotParameters");
  pNumbers = Symbol(kTree, "XCAXAccessibilityAttributesForStringAttributes");
  pValueType = Symbol(kTree, "AXValueGetType");
  pValueGet = Symbol(kTree, "AXValueGetValue");
  pSetValue = Symbol(kTree, "AXUIElementSetAttributeValue");
  pSystemWide = Symbol(kTree, "AXUIElementCreateSystemWide");
  pTimeout = Symbol(kTree, "AXUIElementSetMessagingTimeout");
  pGetPid = Symbol(kTree, "AXUIElementGetPid");
  NeededClass("AXElement");
  NeededClass("XCAccessibilityElement");
  Class app = objc_lookUpClass("AXElement");
  if (app && ![app instancesRespondToSelector:@selector(firstResponder)]) Missing(kTree, @"-[AXElement firstResponder]");
  Class settings = NeededClass("AXSettings");
  Class framework = NeededClass("XCTAccessibilityFramework");
  if (framework && ![framework instancesRespondToSelector:@selector(userTestingSnapshotForElement:options:error:)]) {
    Missing(kTree, @"-[XCTAccessibilityFramework userTestingSnapshotForElement:options:error:]");
  } else {
    gFramework = [[framework alloc] initForRemoteAccess];
  }
  gElements = [NSMutableDictionary dictionary];
  gNumbers = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  // Set on this element, it holds for every request of the process.
  void *everything = pTimeout && pSystemWide ? pSystemWide() : NULL;
  if (everything) {
    pTimeout(everything, kMessagingTimeout);
    CFRelease(everything);
  }
  [[settings sharedInstance] setAutomationEnabled:YES];
}

static NSNumber *NumberFor(id element) {
  NSNumber *number = (__bridge id)CFDictionaryGetValue(gNumbers, (__bridge void *)element);
  if (!number) {
    number = @(gNextNumber++);
    CFDictionarySetValue(gNumbers, (__bridge void *)element, (__bridge void *)number);
    gElements[number] = element;
  }
  return number;
}

// Whether a process draws the Dock's folders on an iPad.
static BOOL DrawsDock(pid_t pid) {
  static pid_t last;
  static BOOL draws;
  if (pid == last) return draws;
  char path[4 * MAXPATHLEN];
  int length = proc_pidpath(pid, path, sizeof path);
  if (length <= 0) return NO;
  NSString *directory = [@(path) stringByDeletingLastPathComponent];
  NSDictionary *info = [NSBundle bundleWithPath:directory].infoDictionary;
  NSDictionary *scenes = info[@"UIApplicationSceneManifest"][@"UISceneConfigurations"];
  draws = scenes[@"SBSUIWindowSceneSessionRoleFloatingDockRemoteContent"] != nil;
  last = pid;
  return draws;
}

// The app in front. iOS 26 names the Dock's folders on an iPad's home screen,
// which are a small part of what the system shows there.
static NSObject *Primary(void) {
  Class elements = objc_lookUpClass("AXElement");
  NSObject *app = [elements primaryApp];
  if (!app || !DrawsDock([app pid]) || ![elements respondsToSelector:@selector(systemApplication)]) return app;
  return [elements systemApplication] ?: app;
}

Reply TreeFocus(void) {
  NSObject *app = Primary();
  NSObject *responder = [app firstResponder];
  // An app doesn't tell of a field in another process's part of its screen,
  // but that process does, for as long as the part is there.
  Class elements = objc_lookUpClass("AXElement"), references = objc_lookUpClass("AXUIElement");
  BOOL reaches = [elements respondsToSelector:@selector(elementWithUIElement:)] &&
      [references respondsToSelector:@selector(uiApplicationWithPid:)];
  if (!responder && reaches && [app pid] == gHost) {
    for (NSNumber *drawer in gDrawers) {
      id reference = [references uiApplicationWithPid:drawer.intValue];
      responder = reference ? [[elements elementWithUIElement:reference] firstResponder] : nil;
      if (responder) break;
    }
  }
  if (!responder) return @{@"pid": @([app pid])};
  return @{@"pid": @([app pid]), @"traits": @([responder traits])};
}

@interface TreeReader : NSObject
@property(nonatomic) NSArray<NSNumber *> *numbers;
@property(nonatomic) NSDictionary *options;
@property(nonatomic) NSMutableArray *nodes;
@property(nonatomic) NSMutableOrderedSet<NSNumber *> *drawers;
@property(nonatomic) NSUInteger reads;
@property(nonatomic) NSUInteger levels;
@property(nonatomic) BOOL truncated;
@end

@implementation TreeReader

- (NSDictionary *)read:(id)element error:(NSError **)error {
  while (self.reads < kMaximumReads) {
    self.reads++;
    NSMutableDictionary *options = [self.options mutableCopy];
    options[@"maxDepth"] = @(self.levels);
    NSError *failure = nil;
    id tree = [gFramework userTestingSnapshotForElement:element options:options error:&failure];
    if ([tree isKindOfClass:NSDictionary.class]) return tree;
    if (error) *error = failure;
    NSNumber *code = failure.userInfo[@"accessibility-error"];
    BOOL tooDeep = [code isKindOfClass:NSNumber.class] && code.integerValue == kErrorIllegalArgument;
    if (!tooDeep || self.levels < 8) return nil;
    self.levels /= 2;
  }
  return nil;
}

- (id)plain:(id)value named:(NSString *)name {
  if ([name isEqual:@"frame"]) {
    CGRect r;
    if (pValueType((__bridge void *)value) != kRectValue || !pValueGet((__bridge void *)value, kRectValue, &r)) return nil;
    if (!isfinite(r.origin.x) || !isfinite(r.origin.y) || !isfinite(r.size.width) || !isfinite(r.size.height)) return nil;
    return @[@(r.origin.x), @(r.origin.y), @(r.size.width), @(r.size.height)];
  }
  if ([name hasSuffix:@"point"]) {
    CGPoint p;
    if (pValueType((__bridge void *)value) != kPointValue || !pValueGet((__bridge void *)value, kPointValue, &p)) return nil;
    return isfinite(p.x) && isfinite(p.y) ? @[@(p.x), @(p.y)] : nil;
  }
  if ([value isKindOfClass:NSAttributedString.class]) return [value string];
  if ([name isEqual:@"traits"] || [name isEqual:@"type"]) return [value isKindOfClass:NSNumber.class] ? value : nil;
  if ([value isKindOfClass:NSNumber.class]) return [value stringValue];
  return [value isKindOfClass:NSString.class] ? value : nil;
}

- (void)add:(NSDictionary *)tree parent:(NSNumber *)parent {
  if (self.nodes.count >= kMaximumNodes) {
    self.truncated = YES;
    return;
  }
  NSDictionary *attributes = tree[@"UIAccessibilitySnapshotKeyAttributes"];
  id element = tree[@"UIAccessibilitySnapshotKeyElement"];
  NSMutableDictionary *node = [NSMutableDictionary dictionary];
  if (element) node[@"ref"] = NumberFor(element);
  if (parent) node[@"parent"] = parent;
  [Attributes() enumerateObjectsUsingBlock:^(NSArray<NSString *> *attribute, NSUInteger i, BOOL *stop) {
    id value = attributes[self.numbers[i]];
    if (!value || value == NSNull.null) return;
    id plain = [self plain:value named:attribute[0]];
    if (plain) node[attribute[0]] = plain;
  }];
  NSNumber *index = @(self.nodes.count);
  [self.nodes addObject:node];

  NSArray *children = tree[@"UIAccessibilitySnapshotKeyChildren"];
  NSNumber *count = tree[@"UIAccessibilitySnapshotKeyChildrenCount"];
  // Where another process draws, such as a web page's, the app's own tree ends
  // in a placeholder without children. Reading from the placeholder reaches
  // the other process.
  BOOL remote = children.count == 0 && [node[@"class"] isEqual:@"AXRemoteElement"];
  BOOL withheld = [count isKindOfClass:NSNumber.class] && count.unsignedIntegerValue > children.count;
  if ((remote || withheld) && element) {
    NSArray *more = [self read:element error:nil][@"UIAccessibilitySnapshotKeyChildren"];
    if (more.count > children.count) children = more;
  }
  // The process of a web page is none that has a field.
  BOOL hosted = parent && [self.nodes[parent.unsignedIntegerValue][@"class"] isEqual:@"_UIScenePresentationView"];
  if (hosted && pGetPid && [node[@"class"] isEqual:@"AXRemoteElement"]) {
    pid_t pid = 0;
    id drawn = children.firstObject[@"UIAccessibilitySnapshotKeyElement"];
    if (drawn && pGetPid((__bridge void *)drawn, &pid) == 0 && pid > 0) [self.drawers addObject:@(pid)];
  }
  if (remote && children.count == 0) node[@"unread"] = @YES;
  if (withheld && children.count < count.unsignedIntegerValue) self.truncated = YES;
  for (NSDictionary *child in children) [self add:child parent:index];
}

@end

Reply TreeRead(void) {
  if (!gFramework || !pDefaults || !pNumbers || !pValueType || !pValueGet) return Failure(@"unavailable", @"accessibility snapshots");
  pid_t pid = [Primary() pid];
  if (pid <= 0) return Failure(@"no-app", @"no frontmost app");

  NSMutableArray *names = [NSMutableArray array];
  for (NSArray *attribute in Attributes()) [names addObject:[@"XC_kAXXCAttribute" stringByAppendingString:attribute[1]]];
  TreeReader *reader = [TreeReader new];
  reader.numbers = pNumbers(names);
  if (reader.numbers.count != names.count) return Failure(@"unavailable", @"accessibility attribute names");
  NSMutableDictionary *options = [pDefaults() mutableCopy];
  options[@"attributes"] = reader.numbers;
  reader.options = options;
  reader.levels = kLevels;
  reader.nodes = [NSMutableArray array];
  reader.drawers = [NSMutableOrderedSet orderedSet];

  id app = [objc_lookUpClass("XCAccessibilityElement") elementWithProcessIdentifier:pid];
  NSError *error = nil;
  NSDictionary *tree = [reader read:(__bridge id)[app AXUIElement] error:&error];
  if (!tree) return Failure(@"unreadable", error.localizedDescription ?: @"the app did not answer");
  [reader add:tree parent:nil];
  gHost = pid;
  gDrawers = reader.drawers;
  return @{@"pid": @(pid), @"nodes": reader.nodes, @"truncated": @(reader.truncated)};
}

Reply TreeSetValue(NSDictionary *request) {
  if (!pSetValue) return Failure(@"unavailable", @"AXUIElementSetAttributeValue");
  id element = gElements[request[@"ref"]];
  if (!element) return Failure(@"unknown-ref", @"no element has this ref");
  int32_t error = pSetValue((__bridge void *)element, kValueAttribute, (__bridge void *)request[@"value"]);
  return error ? Failure(@"refused", [NSString stringWithFormat:@"accessibility error %d", error]) : @{};
}
