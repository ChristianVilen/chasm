// The library Chasm loads into a debug build it launches, to say later which
// code made what is on the screen.
//
// While the app runs it does one thing: it notes the call stack of each view
// as it is made, and for a view from a nib the nib. Nothing is looked up,
// walked or drawn then.
//
// When Chasm asks, the app forks. The child has a copy of the app as it is at
// that moment, reads the views out of the copy and exits, so the app waits
// only for the fork. What SwiftUI has for debugging evaluates its view graph
// and can trap on some screens; that ends the child, not the app.
//
// The app must never fail because of this file: a name of UIKit's own that
// is missing leaves something out, and nothing here is an assertion.

#import <UIKit/UIKit.h>
#import <objc/message.h>
#import <objc/runtime.h>
#import <os/log.h>
#import <os/signpost.h>

#include <dlfcn.h>
#include <errno.h>
#include <execinfo.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <mach/mach.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

// Marked as not for iOS, where the system would refuse it. A simulator's
// processes are the Mac's.
extern pid_t fork(void);

enum {
    kDepth = 48,         // return addresses kept of a view
    kSystemFrames = 24,  // told of a view, between it and the app's code
    kAppFrames = 6,      // told of a view, of the app's code
    kViews = 6000,       // told of a screen
    kText = 200,         // characters of a view's text
    kReadSeconds = 8,    // the child's life
    kMainWaitMs = 3000,  // for the app's main thread
};

// MARK: - While the app runs

// What is noted of a view. The nib's names are shared by its views.
@interface ChasmProbeOrigin : NSObject {
  @public
    NSArray *nib;  // the ID of its loading, resource, directory, strings file
    int depth;
    void *stack[];
}
@end
@implementation ChasmProbeOrigin
@end

static char kOrigin;
static IMP sInitWithFrame, sInitWithCoder, sInstantiate;
static pthread_key_t sNib;

__attribute__((noinline)) static void note(UIView *view, BOOL coded) {
    if (!view) return;
    void *stack[kDepth];
    int depth = backtrace(stack, kDepth);
    // This function and the hook that called it.
    int skip = depth > 2 ? 2 : depth;
    depth -= skip;
    ChasmProbeOrigin *origin = class_createInstance(ChasmProbeOrigin.class, depth * sizeof(void *));
    if (!origin) return;
    memcpy(origin->stack, stack + skip, depth * sizeof(void *));
    origin->depth = depth;
    if (coded) origin->nib = (__bridge NSArray *)pthread_getspecific(sNib);
    objc_setAssociatedObject(view, &kOrigin, origin, OBJC_ASSOCIATION_RETAIN);
}

// The hooks below have what they wrap on the stack above them, so a crash in
// that is told as one in the hook. Chasm knows them by name (`HOOKS` in
// library.rs), and what they do themselves is in functions of its own.

// Initialisers take over the object they are called on and hand over the one
// they return. ARC has to be told so, or it returns the view autoreleased, and
// every view of the app's would live until its pool is drained.
#define INITIALISER __attribute__((ns_returns_retained))
typedef INITIALISER id (*InitWithFrame)(__attribute__((ns_consumed)) id, SEL, CGRect);
typedef INITIALISER id (*InitWithCoder)(__attribute__((ns_consumed)) id, SEL, NSCoder *);

INITIALISER static id initWithFrame(__attribute__((ns_consumed)) id self, SEL _cmd, CGRect frame) {
    id view = ((InitWithFrame)sInitWithFrame)(self, _cmd, frame);
    note(view, NO);
    return view;
}

INITIALISER static id initWithCoder(__attribute__((ns_consumed)) id self, SEL _cmd, NSCoder *coder) {
    id view = ((InitWithCoder)sInitWithCoder)(self, _cmd, coder);
    note(view, YES);
    return view;
}

// An object's instance variable that holds an object, or nil.
static id held(id object, const char *name) {
    Ivar ivar = object ? class_getInstanceVariable(object_getClass(object), name) : NULL;
    const char *type = ivar ? ivar_getTypeEncoding(ivar) : NULL;
    return type && type[0] == '@' ? object_getIvar(object, ivar) : nil;
}

// What is noted of a nib that is about to be loaded.
__attribute__((noinline)) static NSArray *nibOf(id loaded) {
    static atomic_int loads;
    id storage = held(loaded, "storage");
    id names[] = {held(storage, "bundleResourceName"), held(storage, "bundleDirectoryName"),
                  held(storage, "identifierForStringsFile")};
    NSMutableArray *nib = [NSMutableArray arrayWithObject:@(atomic_fetch_add(&loads, 1))];
    for (int i = 0; i < 3; i++)
        [nib addObject:[names[i] isKindOfClass:NSString.class] ? [names[i] copy] : @""];
    return nib;
}

static void endNib(void **outer) { pthread_setspecific(sNib, *outer); }

static NSArray *instantiate(id self, SEL _cmd, id owner, NSDictionary *options) {
    __attribute__((objc_precise_lifetime)) NSArray *nib = nibOf(self);
    // `@finally` would catch an exception and throw it again from here, and
    // the app's crash report would no longer say where it came from.
    __attribute__((cleanup(endNib))) void *outer = pthread_getspecific(sNib);
    pthread_setspecific(sNib, (__bridge void *)nib);
    return ((id(*)(id, SEL, id, id))sInstantiate)(self, _cmd, owner, options);
}

static void hook(Class class, SEL name, IMP with, IMP *original) {
    Method method = class_getInstanceMethod(class, name);
    if (!method) return;
    *original = method_getImplementation(method);
    method_setImplementation(method, with);
}

// MARK: - In the child

static int sOut = -1;
static char sBundle[PATH_MAX];

static void put(const void *bytes, size_t length) {
    const char *at = bytes;
    while (length > 0) {
        ssize_t wrote = write(sOut, at, length);
        if (wrote < 0 && errno == EINTR) continue;
        if (wrote <= 0) _exit(3);
        at += wrote;
        length -= wrote;
    }
}

// `value` with U+FFFD for each half of a character without its other half, as
// `substringToIndex:` leaves of an emoji. JSON can't hold one.
static id mended(id value) {
    if ([value isKindOfClass:NSDictionary.class]) {
        NSMutableDictionary *all = [NSMutableDictionary dictionary];
        for (id key in value) all[key] = mended(value[key]);
        return all;
    }
    if ([value isKindOfClass:NSArray.class]) {
        NSMutableArray *all = [NSMutableArray array];
        for (id item in value) [all addObject:mended(item)];
        return all;
    }
    if (![value isKindOfClass:NSString.class]) return value;
    NSMutableString *text = [value mutableCopy];
    for (NSUInteger i = 0; i < text.length; i++) {
        unichar c = [text characterAtIndex:i];
        BOOL first = CFStringIsSurrogateHighCharacter(c);
        if (!first && !CFStringIsSurrogateLowCharacter(c)) continue;
        if (first && i + 1 < text.length && CFStringIsSurrogateLowCharacter([text characterAtIndex:i + 1])) i++;
        else [text replaceCharactersInRange:NSMakeRange(i, 1) withString:@"\uFFFD"];
    }
    return text;
}

// Writes one line of JSON.
static void tell(NSDictionary *line) {
    NSData *json = [NSJSONSerialization dataWithJSONObject:line options:0 error:nil];
    if (!json) json = [NSJSONSerialization dataWithJSONObject:mended(line) options:0 error:nil];
    if (!json) return;
    put(json.bytes, json.length);
    put("\n", 1);
}

static NSString *cut(NSString *text) {
    if (![text isKindOfClass:NSString.class] || !text.length) return nil;
    if (text.length <= kText) return text;
    return [text substringToIndex:[text rangeOfComposedCharacterSequenceAtIndex:kText].location];
}

static NSNumber *number(CGFloat value) {
    // JSON has no other numbers. Some views are as large as a number can be.
    double hundreds = round(value * 100);
    return isfinite(hundreds) ? @(hundreds / 100) : @0;
}

static NSArray *rect(CGRect r) {
    return @[number(r.origin.x), number(r.origin.y), number(r.size.width), number(r.size.height)];
}

// The number of an image of the app's own, which is told the first time.
static NSNumber *image(const struct mach_header *header, const char *path) {
    static NSMutableDictionary *told;
    if (!told) told = [NSMutableDictionary dictionary];
    NSValue *key = [NSValue valueWithPointer:header];
    NSNumber *known = told[key];
    if (known) return known;
    known = @(told.count);
    told[key] = known;
    NSString *uuid = @"";
    const struct mach_header_64 *mach = (const void *)header;
    const struct load_command *command = (const void *)(mach + 1);
    for (uint32_t i = 0; i < mach->ncmds; i++) {
        if (command->cmd == LC_UUID)
            uuid = [[NSUUID alloc] initWithUUIDBytes:((struct uuid_command *)command)->uuid].UUIDString;
        command = (const void *)((const char *)command + command->cmdsize);
    }
    tell(@{@"image" : known, @"path" : @(path) ?: @"", @"uuid" : uuid});
    return known;
}

static BOOL isApps(const char *path) {
    size_t length = strlen(sBundle);
    return path && length && !strncmp(path, sBundle, length);
}

// Whether a function only makes the object it is asked for.
static BOOL makes(const char *symbol) {
    if (!symbol) return NO;
    const char *method = strchr(symbol, ' ');
    if ((symbol[0] == '-' || symbol[0] == '+') && method) {
        method++;
        while (*method == '_') method++;
        // A class makes one by names of its own, as `+[UIButton
        // buttonWithType:]`, but also calls the app back.
        if (symbol[0] == '+') return strncmp(method, "animate", 7) && strncmp(method, "perform", 7);
        return !strncmp(method, "init", 4);
    }
    return strstr(symbol, "alloc_init") != NULL || !strcmp(symbol, "objc_opt_new");
}

// The app's code that led to a view, innermost first, and whether nothing
// but initialisers lies between.
static void origin(ChasmProbeOrigin *from, NSMutableDictionary *line) {
    NSMutableArray *frames = [NSMutableArray array];
    BOOL direct = YES;
    int system = 0;
    for (int i = 0; i < from->depth && frames.count < kAppFrames; i++) {
        Dl_info info;
        if (!dladdr(from->stack[i], &info)) continue;
        if (isApps(info.dli_fname)) {
            NSNumber *in = image(info.dli_fbase, info.dli_fname);
            [frames addObject:@[in, @((uintptr_t)from->stack[i] - (uintptr_t)info.dli_fbase)]];
        } else if (!frames.count) {
            if (++system > kSystemFrames) break;
            if (!makes(info.dli_sname)) direct = NO;
        } else {
            // Where the app calls the system and that calls the app again.
            if ([frames.lastObject count]) [frames addObject:@[]];
        }
    }
    while (frames.count && ![frames.lastObject count]) [frames removeLastObject];
    if (frames.count) line[@"from"] = frames;
    if (frames.count && direct) line[@"direct"] = @YES;
    if (from->nib) line[@"nib"] = from->nib;
}

// The names of the app's own classes among a class and those above it.
static NSArray *own(Class class) {
    NSMutableArray *names = [NSMutableArray array];
    for (; class && names.count < 8; class = class_getSuperclass(class)) {
        if (!isApps(class_getImageName(class))) break;
        [names addObject:NSStringFromClass(class)];
    }
    return names.count ? names : nil;
}

// The app's object that owns the view, and its property that holds it.
static void owner(UIView *view, NSMutableDictionary *line) {
    UIResponder *next = view.nextResponder;
    if ([next isKindOfClass:UIViewController.class] && isApps(class_getImageName(object_getClass(next))))
        line[@"root"] = @YES;
    for (UIResponder *at = view.nextResponder; at; at = at.nextResponder) {
        if (!isApps(class_getImageName(object_getClass(at)))) continue;
        // Above the views are the app's delegates, which have all of them.
        if (![at isKindOfClass:UIView.class] && ![at isKindOfClass:UIViewController.class]) continue;
        line[@"owner"] = NSStringFromClass(object_getClass(at));
        size_t size = class_getInstanceSize(object_getClass(at));
        for (Class c = object_getClass(at); c && isApps(class_getImageName(c)); c = class_getSuperclass(c)) {
            unsigned count = 0;
            Ivar *ivars = class_copyIvarList(c, &count);
            for (unsigned i = 0; i < count; i++) {
                ptrdiff_t offset = ivar_getOffset(ivars[i]);
                if (offset <= 0 || offset % sizeof(void *) || offset + sizeof(void *) > size) continue;
                void *value;
                memcpy(&value, (char *)(__bridge void *)at + offset, sizeof value);
                if (value == (__bridge void *)view) line[@"property"] = @(ivar_getName(ivars[i]) ?: "");
            }
            free(ivars);
        }
        return;
    }
}

static BOOL isEdited(UIView *view) {
    if ([view isKindOfClass:UITextView.class]) return ((UITextView *)view).editable;
    return [view isKindOfClass:UITextField.class];
}

// What the app has written there. What a person has typed is never told: it
// may be a password, also in a field that isn't secure, as an app can show it.
static NSString *text(UIView *view) {
    if ([view isKindOfClass:UITextField.class]) return cut(((UITextField *)view).placeholder);
    // Also in the views that a field is made of.
    for (UIView *at = view; at; at = at.superview)
        if (isEdited(at)) return nil;
    if ([view isKindOfClass:UILabel.class]) return cut(((UILabel *)view).text);
    if ([view isKindOfClass:UIButton.class]) return cut(((UIButton *)view).currentTitle);
    if ([view isKindOfClass:UITextView.class] && !((UITextView *)view).secureTextEntry)
        return cut(((UITextView *)view).text);
    return nil;
}

// Whether there is something of its own to see. What isn't is still told,
// for what it holds.
static BOOL draws(UIView *view) {
    if ([view isKindOfClass:UILabel.class] || [view isKindOfClass:UIImageView.class]) return YES;
    CALayer *layer = view.layer;
    if (layer.contents || layer.borderWidth > 0) return YES;
    if (layer.class != CALayer.class && view.subviews.count == 0) return YES;
    return layer.backgroundColor && CGColorGetAlpha(layer.backgroundColor) > 0.01;
}

typedef struct {
    NSMutableArray<UIView *> *hosts;
    NSMutableArray<NSNumber *> *hostIDs;
    int count;
} Walk;

static CGRect place(UIView *view) {
    // One without a size can come out as large as a number can be, and would
    // then be over all there is.
    if (CGRectIsEmpty(view.bounds)) return CGRectZero;
    UIWindow *window = view.window ?: (UIWindow *)view;
    CGRect inWindow = [view convertRect:view.bounds toView:nil];
    return [window convertRect:inWindow toCoordinateSpace:window.screen.coordinateSpace];
}

static BOOL hostsSwiftUI(UIView *view) {
    static SEL debug;
    if (!debug) debug = NSSelectorFromString(@"makeViewDebugData");
    return [view respondsToSelector:debug];
}

static void walk(UIView *view, int parent, CGRect clip, Walk *state) {
    if (view.hidden || view.alpha < 0.01 || state->count >= kViews) return;
    CGRect frame = place(view);
    CGRect seen = CGRectIntersection(frame, clip);
    BOOL clips = view.clipsToBounds;
    if (clips && CGRectIsEmpty(seen)) return;
    int number = state->count++;
    NSMutableDictionary *line = [@{
        @"view" : @(number),
        @"class" : NSStringFromClass(object_getClass(view)) ?: @"",
        @"frame" : rect(frame),
    } mutableCopy];
    if (parent >= 0) line[@"in"] = @(parent);
    if (!CGRectEqualToRect(seen, frame)) line[@"seen"] = rect(CGRectIsNull(seen) ? CGRectZero : seen);
    if (draws(view)) line[@"draws"] = @YES;
    line[@"text"] = text(view);
    line[@"id"] = cut(view.accessibilityIdentifier);
    line[@"own"] = own(object_getClass(view));
    if ([view isKindOfClass:UITableViewCell.class]) line[@"reuse"] = cut(((UITableViewCell *)view).reuseIdentifier);
    if ([view isKindOfClass:UICollectionReusableView.class])
        line[@"reuse"] = cut(((UICollectionReusableView *)view).reuseIdentifier);
    owner(view, line);
    ChasmProbeOrigin *from = objc_getAssociatedObject(view, &kOrigin);
    if (from) origin(from, line);
    if (hostsSwiftUI(view)) {
        [state->hosts addObject:view];
        [state->hostIDs addObject:@(number)];
    }
    tell(line);
    for (UIView *child in view.subviews) walk(child, number, clips ? seen : clip, state);
}

// The log's memory isn't there after a fork, and writing to it ends the
// process. Swift does so where a type is first looked up as a protocol's, so
// in a reader all logging is off.
static BOOL sForked;

static bool quietSignpostEnabled(os_log_t log) { return !sForked && os_signpost_enabled(log); }
static os_signpost_id_t quietSignpostID(os_log_t log) {
    return sForked ? OS_SIGNPOST_ID_INVALID : os_signpost_id_generate(log);
}
static bool quietLogEnabled(os_log_t log, os_log_type_t type) { return !sForked && os_log_type_enabled(log, type); }

__attribute__((used, section("__DATA,__interpose"))) static const struct {
    const void *ours, *theirs;
} sQuiet[] = {
    {(const void *)quietSignpostEnabled, (const void *)os_signpost_enabled},
    {(const void *)quietSignpostID, (const void *)os_signpost_id_generate},
    {(const void *)quietLogEnabled, (const void *)os_log_type_enabled},
};

static void ended(int number) { _exit(100 + number); }

// `std::set_terminate`, looked up by the app, since a forked process can't.
static void (*(*sSetTerminate)(void (*)(void)))(void);

// Makes whatever goes wrong end this process and nothing else. A fork inherits
// exception ports and handlers, through which the app's crash reporter or a
// debugger would be told of it as a crash of the app.
static void guard(void) {
    sForked = YES;
    task_set_exception_ports(mach_task_self(), EXC_MASK_ALL, MACH_PORT_NULL, EXCEPTION_DEFAULT, THREAD_STATE_NONE);
    NSSetUncaughtExceptionHandler(NULL);
    if (sSetTerminate) sSetTerminate(abort);
    int signals[] = {SIGTRAP, SIGSEGV, SIGBUS, SIGILL, SIGABRT, SIGFPE, SIGSYS, SIGALRM, SIGPIPE};
    for (size_t i = 0; i < sizeof signals / sizeof *signals; i++) {
        struct sigaction action = {.sa_handler = ended};
        sigaction(signals[i], &action, NULL);
        sigset_t set;
        sigemptyset(&set);
        sigaddset(&set, signals[i]);
        pthread_sigmask(SIG_UNBLOCK, &set, NULL);
    }
}

static void (*sReadHost)(void *, int, int);
static void (*sReadLines)(void *const *, const int *, int, void *const *, int, int);
// The functions of the app's images that know the exact lines of views, if
// it was built with them.
static void *sLines[32];
static int sLineCount;

// SwiftUI's views. A host that ends the reader is told as unread, and the
// next one is read by another reader.
static void readSwiftUI(Walk *state) {
    int next = 0, total = (int)state->hosts.count;
    int channel[2];
    while (next < total) {
        if (pipe(channel)) return;
        pid_t reader = fork();
        if (reader < 0) {
            close(channel[0]);
            close(channel[1]);
            return;
        }
        if (reader == 0) {
            guard();
            alarm(kReadSeconds - 2);
            if (!sReadHost) _exit(2);
            for (int i = next; i < total; i++) {
                write(channel[1], &i, sizeof i);
                sReadHost((__bridge void *)state->hosts[i], state->hostIDs[i].intValue, sOut);
            }
            _exit(0);
        }
        close(channel[1]);
        int at = next, value;
        while (read(channel[0], &value, sizeof value) == sizeof value) at = value;
        close(channel[0]);
        int status = 0;
        while (waitpid(reader, &status, 0) < 0 && errno == EINTR) {}
        if (WIFEXITED(status) && WEXITSTATUS(status) == 0) return;
        int why = WIFEXITED(status) ? WEXITSTATUS(status) : -1;
        // It may have ended within a line.
        put("\n", 1);
        BOOL all = why == 2 || why == 100 + SIGALRM;
        for (int i = at; i < (all ? total : at + 1); i++)
            tell(@{@"unread" : state->hostIDs[i], @"why" : @(why)});
        if (all) return;
        next = at + 1;
    }
}

// The exact lines of SwiftUI's views, as far as the app was built with them.
static void readLines(Walk *state) {
    int total = (int)state->hosts.count;
    if (!sReadLines || !sLineCount || !total) return;
    pid_t reader = fork();
    if (reader < 0) return;
    if (reader == 0) {
        guard();
        alarm(kReadSeconds - 2);
        void **hosts = calloc(total, sizeof *hosts);
        int *numbers = calloc(total, sizeof *numbers);
        for (int i = 0; i < total; i++) {
            hosts[i] = (__bridge void *)state->hosts[i];
            numbers[i] = state->hostIDs[i].intValue;
        }
        sReadLines(hosts, numbers, total, sLines, sLineCount, sOut);
        _exit(0);
    }
    int status = 0;
    while (waitpid(reader, &status, 0) < 0 && errno == EINTR) {}
    if (WIFEXITED(status) && WEXITSTATUS(status) == 0) return;
    // It may have ended within a line.
    put("\n", 1);
    tell(@{@"untold" : @(WIFEXITED(status) ? WEXITSTATUS(status) : -1)});
}

static void readScreen(void) {
    Walk state = {[NSMutableArray array], [NSMutableArray array], 0};
    NSMutableArray<UIWindow *> *windows = [NSMutableArray array];
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes)
        if ([scene isKindOfClass:UIWindowScene.class] && scene.activationState != UISceneActivationStateBackground)
            [windows addObjectsFromArray:((UIWindowScene *)scene).windows];
    [windows sortWithOptions:NSSortStable
             usingComparator:^(UIWindow *a, UIWindow *b) {
                 return a.windowLevel < b.windowLevel   ? NSOrderedAscending
                        : a.windowLevel > b.windowLevel ? NSOrderedDescending
                                                        : NSOrderedSame;
             }];
    // Also those that no view was made from: their sources are asked about.
    for (uint32_t i = 0; i < _dyld_image_count(); i++)
        if (isApps(_dyld_get_image_name(i))) image(_dyld_get_image_header(i), _dyld_get_image_name(i));
    for (UIWindow *window in windows) walk(window, -1, window.screen.bounds, &state);
    readLines(&state);
    readSwiftUI(&state);
    tell(@{@"end" : @YES, @"cut" : @(state.count >= kViews)});
}

// MARK: - Answering

static char sLibrary[PATH_MAX];

// The part that reads SwiftUI is loaded once a screen is asked for, and by
// the app, since a forked process can't load anything.
static void loadReader(void) {
    // The app may have loaded more of its code since the last time.
    sLineCount = 0;
    for (uint32_t i = 0; i < _dyld_image_count(); i++) {
        const char *path = _dyld_get_image_name(i);
        if (!isApps(path) || sLineCount == sizeof sLines / sizeof *sLines) continue;
        void *image = dlopen(path, RTLD_LAZY | RTLD_NOLOAD);
        void *lines = image ? dlsym(image, "chasm_lines_read_1") : NULL;
        BOOL known = !lines;
        for (int k = 0; k < sLineCount; k++) known |= sLines[k] == lines;
        if (!known) sLines[sLineCount++] = lines;
        if (image) dlclose(image);
    }
    static BOOL tried;
    if (tried) return;
    tried = YES;
    void *loaded = dlopen(sLibrary, RTLD_NOW | RTLD_LOCAL);
    if (!loaded) return;
    sReadHost = dlsym(loaded, "chasm_probe_swiftui");
    sReadLines = dlsym(loaded, "chasm_probe_lines");
}

// Has the app fork as its main thread is between two events, and waits for
// the child to have written everything to `to`.
static void answerScreen(int to) {
    loadReader();
    __block atomic_int phase = 0;  // 0 waiting, 1 forking, 2 given up
    __block pid_t child = -1;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_main_queue(), ^{
        int waiting = 0;
        if (!atomic_compare_exchange_strong(&phase, &waiting, 1)) return;
        pid_t pid = fork();
        if (pid == 0) {
            guard();
            alarm(kReadSeconds);
            sOut = to;
            @autoreleasepool {
                readScreen();
            }
            _exit(0);
        }
        child = pid;
        dispatch_semaphore_signal(done);
    });
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, kMainWaitMs * NSEC_PER_MSEC))) {
        int waiting = 0;
        if (atomic_compare_exchange_strong(&phase, &waiting, 2)) {
            dprintf(to, "{\"failed\":\"busy\"}\n");
            return;
        }
        dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    }
    if (child < 0) {
        dprintf(to, "{\"failed\":\"fork\"}\n");
        return;
    }
    int status = 0;
    while (waitpid(child, &status, 0) < 0 && errno == EINTR) {}
    if (!WIFEXITED(status) || WEXITSTATUS(status))
        dprintf(to, "\n{\"failed\":\"read\",\"why\":%d}\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
}

static void *serve(void *arg) {
    pthread_setname_np("chasm-probe");
    int listening = (int)(intptr_t)arg;
    for (;;) {
        int client = accept(listening, NULL, NULL);
        if (client < 0) {
            if (errno == EINTR || errno == ECONNABORTED) continue;
            return NULL;
        }
        fcntl(client, F_SETFD, FD_CLOEXEC);
        int on = 1;
        setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &on, sizeof on);
        struct timeval limit = {.tv_sec = 5};
        setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit);
        setsockopt(client, SOL_SOCKET, SO_SNDTIMEO, &limit, sizeof limit);
        uid_t uid = -1;
        gid_t gid;
        char asked = 0;
        if (!getpeereid(client, &uid, &gid) && uid == getuid() && read(client, &asked, 1) == 1) {
            if (asked == 'h') {
                write(client, "\n", 1);
            } else if (asked == 's') {
                answerScreen(client);
            }
        }
        close(client);
    }
}

__attribute__((constructor)) static void start(void) {
    const char *directory = getenv("CHASM_PROBE_DIR");
    // Extensions and helpers of the app inherit its environment.
    if (!directory || !NSClassFromString(@"UIView") || NSBundle.mainBundle.infoDictionary[@"NSExtension"]) return;
    Dl_info info;
    if (!dladdr((void *)start, &info) || !info.dli_fname) return;
    const char *name = strrchr(info.dli_fname, '/');
    if (!name) return;
    snprintf(sLibrary, sizeof sLibrary, "%.*s/libChasmProbeSwiftUI.dylib", (int)(name - info.dli_fname), info.dli_fname);

    char path[PATH_MAX];
    uint32_t size = sizeof path;
    if (_NSGetExecutablePath(path, &size) || !realpath(path, sBundle)) return;
    char *end = strrchr(sBundle, '/');
    if (!end) return;
    end[1] = 0;

    struct sockaddr_un address = {.sun_family = AF_UNIX};
    int length = snprintf(address.sun_path, sizeof address.sun_path, "%s/%d", directory, getpid());
    if (length < 0 || length >= (int)sizeof address.sun_path) return;
    int listening = socket(AF_UNIX, SOCK_STREAM, 0);
    if (listening < 0) return;
    fcntl(listening, F_SETFD, FD_CLOEXEC);
    unlink(address.sun_path);
    pthread_t thread;
    if (pthread_key_create(&sNib, NULL) || bind(listening, (struct sockaddr *)&address, sizeof address) ||
        listen(listening, 4) || pthread_create(&thread, NULL, serve, (void *)(intptr_t)listening)) {
        close(listening);
        unlink(address.sun_path);
        return;
    }
    pthread_detach(thread);

    sSetTerminate = dlsym(RTLD_DEFAULT, "_ZSt13set_terminatePFvvE");
    // What SwiftUI is to keep of each view for its debugging: the type, the
    // position and the size. It reads this once, with its first view.
    setenv("SWIFTUI_VIEW_DEBUG", "25", 0);
    hook(UIView.class, @selector(initWithFrame:), (IMP)initWithFrame, &sInitWithFrame);
    hook(UIView.class, @selector(initWithCoder:), (IMP)initWithCoder, &sInitWithCoder);
    hook(UINib.class, @selector(instantiateWithOwner:options:), (IMP)instantiate, &sInstantiate);
}
