// The app the live tests load the probe into. What happens in it is appended
// to Documents/log.jsonl. `-screen` picks what it does.
#import <UIKit/UIKit.h>
#import <fcntl.h>
#import <mach/mach.h>
#import <pthread.h>

static int gLog = -1;
static pid_t gApp;

static void Log(NSDictionary *event) {
  NSMutableData *line = [[NSJSONSerialization dataWithJSONObject:event options:0 error:nil] mutableCopy];
  [line appendBytes:"\n" length:1];
  write(gLog, line.bytes, line.length);
}

static NSString *Screen(void) {
  return [NSUserDefaults.standardUserDefaults stringForKey:@"screen"] ?: @"views";
}

// Counts the views of its class there are.
static int gAlive;
@interface Counted : UIView
@end
@implementation Counted
- (instancetype)initWithFrame:(CGRect)frame {
  if ((self = [super initWithFrame:frame])) gAlive++;
  return self;
}
- (instancetype)initWithCoder:(NSCoder *)coder {
  if ((self = [super initWithCoder:coder])) gAlive++;
  return self;
}
- (void)dealloc { gAlive--; }
@end

// Makes views and drops them in one pool, and logs how many were there at once.
static void LogLives(void) {
  @autoreleasepool {
    int most = 0;
    for (int i = 0; i < 100; i++) {
      Counted *view = [[Counted alloc] initWithFrame:CGRectMake(0, 0, 10, 10)];
      view.tag = i;
      most = MAX(most, gAlive);
    }
    __weak UIView *dropped;
    {
      __attribute__((objc_precise_lifetime)) Counted *view = [[Counted alloc] initWithFrame:CGRectZero];
      dropped = view;
    }
    Log(@{@"e": @"made", @"most": @(most), @"left": @(gAlive), @"weak": @(dropped != nil)});
  }
  NSData *archive;
  @autoreleasepool {
    archive = [NSKeyedArchiver archivedDataWithRootObject:[[Counted alloc] initWithFrame:CGRectZero]
                                    requiringSecureCoding:NO error:nil];
  }
  int before = gAlive;
  @autoreleasepool {
    NSKeyedUnarchiver *coder = [[NSKeyedUnarchiver alloc] initForReadingFromData:archive error:nil];
    coder.requiresSecureCoding = NO;
    [coder decodeObjectForKey:NSKeyedArchiveRootObjectKey];
  }
  Log(@{@"e": @"coded", @"left": @(gAlive - before)});
}

// Fails in the process that reads the views and not in the app.
@interface FailsWhenRead : UIView
@end
@implementation FailsWhenRead
- (NSString *)accessibilityIdentifier {
  if (gApp && getpid() != gApp) {
    if ([Screen() isEqual:@"throws"]) [NSException raise:@"Fixture" format:@"read"];
    __builtin_trap();
  }
  return @"fails";
}
@end

// A crash reporter as apps have them: it is told of the crashes of whatever
// has its exception port, and of exceptions that nothing catches.
typedef struct {
  mach_msg_header_t head;
  NDR_record_t ndr;
  kern_return_t result;
} ExceptionReply;

static void *Report(void *arg) {
  mach_port_t port = (mach_port_t)(uintptr_t)arg;
  struct { mach_msg_header_t head; char body[2048]; } request;
  for (;;) {
    if (mach_msg(&request.head, MACH_RCV_MSG, 0, sizeof request, port, 0, MACH_PORT_NULL)) return NULL;
    @autoreleasepool { Log(@{@"e": @"reported", @"by": @"port"}); }
    ExceptionReply reply = {.ndr = NDR_record, .result = KERN_FAILURE};
    reply.head.msgh_bits = MACH_MSGH_BITS(MACH_MSGH_BITS_REMOTE(request.head.msgh_bits), 0);
    reply.head.msgh_remote_port = request.head.msgh_remote_port;
    reply.head.msgh_size = sizeof reply;
    reply.head.msgh_id = request.head.msgh_id + 100;
    mach_msg(&reply.head, MACH_SEND_MSG, sizeof reply, 0, MACH_PORT_NULL, 0, MACH_PORT_NULL);
  }
}

static void Uncaught(NSException *exception) { Log(@{@"e": @"reported", @"by": @"handler"}); }

static void StartReporter(void) {
  mach_port_t port;
  mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &port);
  mach_port_insert_right(mach_task_self(), port, port, MACH_MSG_TYPE_MAKE_SEND);
  pthread_t thread;
  pthread_create(&thread, NULL, Report, (void *)(uintptr_t)port);
  task_set_exception_ports(mach_task_self(), EXC_MASK_BAD_ACCESS | EXC_MASK_BAD_INSTRUCTION | EXC_MASK_BREAKPOINT,
                           port, (int)(EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES), THREAD_STATE_NONE);
  NSSetUncaughtExceptionHandler(Uncaught);
}

@interface Owner : UIViewController
@end
@implementation Owner
- (UILabel *)label:(NSString *)text at:(CGFloat)y in:(UIView *)parent {
  UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(20, y, 300, 30)];
  label.text = text;
  [parent addSubview:label];
  return label;
}
- (void)viewDidLoad {
  [super viewDidLoad];
  self.view.backgroundColor = UIColor.systemBackgroundColor;
  [self label:@"Whole" at:100 in:self.view];
  // Text cut in the middle of an emoji, as `substringToIndex:` does.
  UILabel *cut = [self label:[@"Cut \U0001F600" substringToIndex:5] at:140 in:self.view];
  [self label:@"Inside" at:0 in:cut];

  UITextField *password = [[UITextField alloc] initWithFrame:CGRectMake(20, 180, 300, 40)];
  password.placeholder = @"Password";
  password.accessibilityIdentifier = @"password";
  password.secureTextEntry = YES;
  password.text = @"hunter2";
  password.secureTextEntry = NO;
  [self.view addSubview:password];
  for (int i = 0; i < 2; i++) {
    UITextView *text = [[UITextView alloc] initWithFrame:CGRectMake(20, 240 + 60 * i, 300, 50)];
    text.editable = i == 0;
    text.text = i ? @"Printed" : @"hunter3";
    [self.view addSubview:text];
  }
  if ([@[@"traps", @"throws"] containsObject:Screen()])
    [self.view addSubview:[[FailsWhenRead alloc] initWithFrame:CGRectMake(0, 400, 10, 10)]];
}
- (void)viewDidAppear:(BOOL)animated {
  [super viewDidAppear:animated];
  Log(@{@"e": @"active"});
}
@end

@interface AppDelegate : UIResponder <UIApplicationDelegate>
@property(nonatomic) UIWindow *window;
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)options {
  gApp = getpid();
  NSString *path = [NSHomeDirectory() stringByAppendingPathComponent:@"Documents/log.jsonl"];
  gLog = open(path.fileSystemRepresentation, O_CREAT | O_TRUNC | O_WRONLY | O_APPEND, 0644);
  StartReporter();
  LogLives();
  return YES;
}
@end

@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>
@property(nonatomic) UIWindow *window;
@end
@implementation SceneDelegate
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)s options:(UISceneConnectionOptions *)o {
  self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
  self.window.rootViewController = [Owner new];
  [self.window makeKeyAndVisible];
}
@end

int main(int argc, char **argv) {
  @autoreleasepool { return UIApplicationMain(argc, argv, nil, @"AppDelegate"); }
}
