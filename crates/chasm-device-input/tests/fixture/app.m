// The app the live tests drive. Every state change is appended to Documents/log.jsonl with a
// CLOCK_UPTIME_RAW stamp, which the host shares, so effects and latency are read
// from the app itself and not from an injection call's return value.
#import <AuthenticationServices/AuthenticationServices.h>
#import <PhotosUI/PhotosUI.h>
#import <SafariServices/SafariServices.h>
#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>
#import <WebKit/WebKit.h>
#import <fcntl.h>

@interface SwiftScreen : NSObject
+ (UIViewController *)make;
+ (UIViewController *)make:(NSString *)name;
@end

static int gLog = -1;
void FixtureLog(NSDictionary *event);
static void Log(NSDictionary *event) {
  NSMutableDictionary *line = [event mutableCopy];
  line[@"t"] = @(clock_gettime_nsec_np(CLOCK_UPTIME_RAW));
  NSMutableData *data = [[NSJSONSerialization dataWithJSONObject:line options:0 error:nil] mutableCopy];
  [data appendBytes:"\n" length:1];
  write(gLog, data.bytes, data.length);
}

void FixtureLog(NSDictionary *event) { Log(event); }

@interface ListController : UITableViewController
@end
@implementation ListController
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"List";
  [self.tableView registerClass:UITableViewCell.class forCellReuseIdentifier:@"c"];
}
- (NSInteger)tableView:(UITableView *)t numberOfRowsInSection:(NSInteger)s { return 200; }
- (UITableViewCell *)tableView:(UITableView *)t cellForRowAtIndexPath:(NSIndexPath *)p {
  UITableViewCell *cell = [t dequeueReusableCellWithIdentifier:@"c" forIndexPath:p];
  cell.textLabel.text = [NSString stringWithFormat:@"Row %ld", (long)p.row];
  return cell;
}
- (void)tableView:(UITableView *)t didSelectRowAtIndexPath:(NSIndexPath *)p { Log(@{@"e": @"row", @"row": @(p.row)}); }
- (void)scrollViewDidScroll:(UIScrollView *)v { Log(@{@"e": @"scroll", @"y": @(v.contentOffset.y)}); }
@end

@interface MainController : UIViewController <UITextViewDelegate>
@end
@implementation MainController {
  UILabel *_status, *_ticks;
  UITextField *_field;
  UITextView *_notes;
  UIActivityIndicatorView *_spinner;
  UIView *_pulse;
  NSTimer *_ticker;
  NSInteger _count, _loads, _tick;
}
- (UIButton *)button:(NSString *)title id:(NSString *)identifier frame:(CGRect)frame action:(SEL)action {
  UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
  [b setTitle:title forState:UIControlStateNormal];
  b.accessibilityIdentifier = identifier;
  b.frame = frame;
  b.backgroundColor = UIColor.secondarySystemBackgroundColor;
  [b addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
  [self.view addSubview:b];
  return b;
}
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"Fixture";
  self.view.backgroundColor = UIColor.systemBackgroundColor;
  _status = [[UILabel alloc] initWithFrame:CGRectMake(20, 110, 200, 30)];
  _status.accessibilityIdentifier = @"status";
  _status.text = @"Ready";
  [self.view addSubview:_status];
  _ticks = [[UILabel alloc] initWithFrame:CGRectMake(230, 110, 140, 30)];
  _ticks.accessibilityIdentifier = @"ticks";
  _ticks.text = @"tick 0";
  [self.view addSubview:_ticks];
  for (int i = 0; i < 6; i++) {
    UIButton *b = [self button:[NSString stringWithFormat:@"T%d", i] id:[NSString stringWithFormat:@"target-%d", i]
                         frame:CGRectMake(20 + (i % 3) * 120, 150 + (i / 3) * 50, 110, 44) action:@selector(tap:)];
    b.tag = i;
  }
  _field = [[UITextField alloc] initWithFrame:CGRectMake(20, 255, 350, 40)];
  _field.borderStyle = UITextBorderStyleRoundedRect;
  _field.placeholder = @"Name";
  _field.accessibilityIdentifier = @"field";
  _field.autocorrectionType = UITextAutocorrectionTypeNo;
  _field.autocapitalizationType = UITextAutocapitalizationTypeNone;
  _field.spellCheckingType = UITextSpellCheckingTypeNo;
  _field.smartQuotesType = UITextSmartQuotesTypeNo;
  _field.smartDashesType = UITextSmartDashesTypeNo;
  _field.inlinePredictionType = UITextInlinePredictionTypeNo;
  [_field addTarget:self action:@selector(edited) forControlEvents:UIControlEventEditingChanged];
  [_field addTarget:self action:@selector(focused) forControlEvents:UIControlEventEditingDidBegin];
  [self.view addSubview:_field];
  _notes = [[UITextView alloc] initWithFrame:CGRectMake(20, 300, 350, 60)];
  _notes.accessibilityIdentifier = @"notes";
  _notes.layer.borderWidth = 1;
  _notes.delegate = self;  // default correction settings, as a real app has
  [self.view addSubview:_notes];
  UIView *pad = [[UIView alloc] initWithFrame:CGRectMake(20, 365, 350, 55)];
  pad.backgroundColor = UIColor.systemTealColor;
  pad.isAccessibilityElement = YES;
  pad.accessibilityLabel = @"Pad";
  pad.accessibilityIdentifier = @"pad";
  [pad addGestureRecognizer:[[UIPanGestureRecognizer alloc] initWithTarget:self action:@selector(pan:)]];
  [self.view addSubview:pad];
  [self button:@"Load" id:@"load" frame:CGRectMake(20, 425, 80, 40) action:@selector(load)];
  [self button:@"Endless" id:@"endless" frame:CGRectMake(105, 425, 80, 40) action:@selector(endless)];
  [self button:@"Ticker" id:@"ticker" frame:CGRectMake(190, 425, 80, 40) action:@selector(ticker)];
  [self button:@"List" id:@"list" frame:CGRectMake(275, 425, 80, 40) action:@selector(list)];
  [self button:@"Clear" id:@"clear" frame:CGRectMake(20, 70 + 400, 80, 36) action:@selector(clear)];
  [self button:@"SwiftUI" id:@"swiftui" frame:CGRectMake(190, 470, 80, 36) action:@selector(swiftui)];
  [self button:@"Ask" id:@"ask" frame:CGRectMake(275, 470, 80, 36) action:@selector(ask)];
  _spinner = [[UIActivityIndicatorView alloc] initWithActivityIndicatorStyle:UIActivityIndicatorViewStyleMedium];
  _spinner.center = CGPointMake(380, 125);
  [self.view addSubview:_spinner];
  _pulse = [[UIView alloc] initWithFrame:CGRectMake(120, 472, 30, 30)];
  _pulse.backgroundColor = UIColor.systemPinkColor;
  [self.view addSubview:_pulse];
}
- (void)tap:(UIButton *)b {
  _count++;
  _status.text = [NSString stringWithFormat:@"Taps %ld", (long)_count];
  Log(@{@"e": @"tap", @"id": @(b.tag), @"n": @(_count)});
}
- (void)edited { Log(@{@"e": @"text", @"v": _field.text}); }
- (void)focused { Log(@{@"e": @"focus"}); }
- (void)textViewDidChange:(UITextView *)v { Log(@{@"e": @"notes", @"v": v.text}); }
- (void)clear { _field.text = @""; _notes.text = @""; Log(@{@"e": @"clear"}); }
- (void)pan:(UIPanGestureRecognizer *)g {
  CGPoint d = [g translationInView:g.view];
  Log(@{@"e": @"pan", @"state": @(g.state), @"dx": @(d.x), @"x": @([g locationInView:nil].x), @"y": @([g locationInView:nil].y)});
}
- (void)load {
  _status.text = @"Loading";
  [_spinner startAnimating];
  Log(@{@"e": @"load"});
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 700 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
    [self->_spinner stopAnimating];
    self->_status.text = [NSString stringWithFormat:@"Loaded %ld", (long)++self->_loads];
    Log(@{@"e": @"loaded", @"n": @(self->_loads)});
  });
}
- (void)endless {
  if (_spinner.isAnimating) { [_spinner stopAnimating]; [_pulse.layer removeAllAnimations]; _status.text = @"Endless off"; }
  else {
    [_spinner startAnimating];
    CABasicAnimation *a = [CABasicAnimation animationWithKeyPath:@"opacity"];
    a.fromValue = @1; a.toValue = @0.2; a.duration = 0.4; a.autoreverses = YES; a.repeatCount = HUGE_VALF;
    [_pulse.layer addAnimation:a forKey:@"pulse"];
    _status.text = @"Endless on";
  }
  Log(@{@"e": @"endless", @"on": @(_spinner.isAnimating)});
}
- (void)ticker {
  if (_ticker) { [_ticker invalidate]; _ticker = nil; }
  else _ticker = [NSTimer scheduledTimerWithTimeInterval:0.1 repeats:YES block:^(NSTimer *t) {
    self->_ticks.text = [NSString stringWithFormat:@"tick %ld", (long)++self->_tick]; }];
  Log(@{@"e": @"ticker", @"on": @(_ticker != nil)});
}
- (void)swiftui { Log(@{@"e": @"swiftui"}); [self.navigationController pushViewController:[SwiftScreen make] animated:YES]; }
- (void)ask {
  Log(@{@"e": @"ask"});
  [UNUserNotificationCenter.currentNotificationCenter requestAuthorizationWithOptions:UNAuthorizationOptionAlert
      completionHandler:^(BOOL granted, NSError *e) { Log(@{@"e": @"asked", @"granted": @(granted)}); }];
}
- (void)list { Log(@{@"e": @"list"}); [self.navigationController pushViewController:[ListController new] animated:YES]; }
@end

// Logs every touch as delivered, in window points, with how many are down.
@interface TouchView : UIView
@end
@implementation TouchView
- (void)log:(NSString *)phase touches:(NSSet<UITouch *> *)touches event:(UIEvent *)event {
  NSMutableArray *points = [NSMutableArray array];
  for (UITouch *t in event.allTouches) {
    CGPoint p = [t locationInView:nil];
    [points addObject:@[@(p.x), @(p.y)]];
  }
  Log(@{@"e": @"touch", @"phase": phase, @"changed": @(touches.count), @"points": points});
}
- (void)touchesBegan:(NSSet *)t withEvent:(UIEvent *)e { [self log:@"down" touches:t event:e]; }
- (void)touchesMoved:(NSSet *)t withEvent:(UIEvent *)e { [self log:@"move" touches:t event:e]; }
- (void)touchesEnded:(NSSet *)t withEvent:(UIEvent *)e { [self log:@"up" touches:t event:e]; }
- (void)touchesCancelled:(NSSet *)t withEvent:(UIEvent *)e { [self log:@"cancel" touches:t event:e]; }
@end

@interface TouchController : UIViewController
@end
@implementation TouchController
- (void)loadView {
  self.view = [TouchView new];
  self.view.multipleTouchEnabled = YES;
  self.view.backgroundColor = UIColor.systemTealColor;
}
- (void)viewDidLoad {
  [super viewDidLoad];
  // One mark in each corner and one in the middle, to compare frames and taps.
  for (int i = 0; i < 5; i++) {
    UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
    [b setTitle:[NSString stringWithFormat:@"M%d", i] forState:UIControlStateNormal];
    b.accessibilityIdentifier = [NSString stringWithFormat:@"mark-%d", i];
    b.backgroundColor = UIColor.systemBackgroundColor;
    b.tag = i;
    [b addTarget:self action:@selector(mark:) forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:b];
  }
}
- (void)viewDidLayoutSubviews {
  [super viewDidLayoutSubviews];
  CGRect r = UIEdgeInsetsInsetRect(self.view.bounds, self.view.safeAreaInsets);
  CGPoint at[] = {{0, 0}, {r.size.width - 60, 0}, {0, r.size.height - 40}, {r.size.width - 60, r.size.height - 40}, {r.size.width / 2 - 30, r.size.height / 2 - 20}};
  for (UIView *v in self.view.subviews) v.frame = CGRectMake(r.origin.x + at[v.tag].x, r.origin.y + at[v.tag].y, 60, 40);
  Log(@{@"e": @"layout", @"w": @(self.view.bounds.size.width), @"h": @(self.view.bounds.size.height)});
}
- (void)mark:(UIButton *)b { Log(@{@"e": @"mark", @"id": @(b.tag)}); }
@end

@interface WebController : UIViewController <WKScriptMessageHandler>
@end
@implementation WebController
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"Web";
  WKWebViewConfiguration *config = [WKWebViewConfiguration new];
  [config.userContentController addScriptMessageHandler:self name:@"log"];
  WKWebView *web = [[WKWebView alloc] initWithFrame:self.view.bounds configuration:config];
  web.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
  web.accessibilityIdentifier = @"web";
  [self.view addSubview:web];
  [web loadHTMLString:@"<meta name=viewport content='width=device-width'><h1>Page</h1><p id=out>none</p>"
      "<button onclick=\"out.textContent='pressed';webkit.messageHandlers.log.postMessage('press')\">Press me</button><br><br>"
      "<input aria-label=Query oninput='webkit.messageHandlers.log.postMessage(this.value)'><br><br>"
      "<input type=password aria-label=Password oninput='document.body.style.background=this.value?\"red\":\"white\";webkit.messageHandlers.log.postMessage(this.value)'><br><br>"
      "<textarea aria-label=Notes></textarea><div contenteditable role=textbox aria-label=Editor>old</div>"
      // A field that gets the keyboard has the cursor in the middle of its text.
      "<script>addEventListener('focusin',e=>setTimeout(()=>{let f=e.target,m=f.value?.length>>1;"
      "if(m){f.setSelectionRange(m,m);webkit.messageHandlers.log.postMessage('middle')}},50))</script>" baseURL:nil];
}
- (void)userContentController:(WKUserContentController *)c didReceiveScriptMessage:(WKScriptMessage *)m { Log(@{@"e": @"web", @"v": m.body}); }
@end

@interface FieldsController : UIViewController
@end
@implementation FieldsController
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"Fields";
  self.view.backgroundColor = UIColor.systemBackgroundColor;
  NSArray *names = @[@"plain", @"secret", @"number"];
  for (NSUInteger i = 0; i < names.count; i++) {
    UITextField *f = [[UITextField alloc] initWithFrame:CGRectMake(20, 120 + 50 * i, 300, 40)];
    f.borderStyle = UITextBorderStyleRoundedRect;
    f.placeholder = [names[i] capitalizedString];
    f.accessibilityIdentifier = names[i];
    f.secureTextEntry = i == 1;
    if (i == 2) f.keyboardType = UIKeyboardTypeNumberPad;
    f.autocapitalizationType = UITextAutocapitalizationTypeNone;
    [f addTarget:self action:@selector(edited:) forControlEvents:UIControlEventEditingChanged];
    [self.view addSubview:f];
  }
}
- (void)edited:(UITextField *)f { Log(@{@"e": @"field", @"id": f.accessibilityIdentifier, @"v": f.text}); }
@end

// A login whose background is red exactly while a password it holds is shown, as
// dots or otherwise, so that a picture says so by its colour. The eye shows the
// text, and `next` leaves for a screen without it. `code` takes digits as apps
// with a passcode do, in a view of its own that is no text field.
@interface CodeView : UIView <UIKeyInput>
@end
@implementation CodeView {
  NSMutableString *_code;
}
- (BOOL)canBecomeFirstResponder { return YES; }
- (BOOL)hasText { return _code.length > 0; }
- (void)insertText:(NSString *)text {
  if (!_code) _code = [NSMutableString string];
  [_code appendString:text];
  Log(@{@"e": @"code", @"n": @(_code.length)});
}
- (void)deleteBackward {}
@end

@interface LoginController : UIViewController
@end
@implementation LoginController {
  UITextField *_user, *_password;
}
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"Login";
  self.view.backgroundColor = UIColor.whiteColor;
  _user = [self field:@"user" at:120];
  _password = [self field:@"password" at:200];
  _password.secureTextEntry = YES;
  [self button:@"eye" at:20 action:@selector(eye)];
  [self button:@"next" at:110 action:@selector(next)];
  [self button:@"code" at:200 action:@selector(code)];
}
- (UITextField *)field:(NSString *)name at:(CGFloat)y {
  UITextField *f = [[UITextField alloc] initWithFrame:CGRectMake(20, y, 360, 70)];
  f.font = [UIFont systemFontOfSize:48];
  f.backgroundColor = UIColor.whiteColor;
  f.accessibilityIdentifier = name;
  f.autocapitalizationType = UITextAutocapitalizationTypeNone;
  f.autocorrectionType = UITextAutocorrectionTypeNo;
  [f addTarget:self action:@selector(edited:) forControlEvents:UIControlEventEditingChanged];
  [self.view addSubview:f];
  return f;
}
- (void)button:(NSString *)name at:(CGFloat)x action:(SEL)action {
  UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
  [b setTitle:name forState:UIControlStateNormal];
  b.accessibilityIdentifier = name;
  b.frame = CGRectMake(x, 290, 80, 44);
  [b addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
  [self.view addSubview:b];
}
- (void)edited:(UITextField *)f {
  self.view.backgroundColor = _password.text.length ? UIColor.redColor : UIColor.whiteColor;
  Log(@{@"e": @"login", @"id": f.accessibilityIdentifier, @"n": @(f.text.length)});
}
- (void)eye { _password.secureTextEntry = !_password.secureTextEntry; }
- (void)next {
  UIViewController *done = [UIViewController new];
  done.view.backgroundColor = UIColor.greenColor;
  done.title = @"Done";
  [self.navigationController pushViewController:done animated:YES];
}
- (void)code {
  CodeView *view = [[CodeView alloc] initWithFrame:CGRectMake(20, 350, 360, 60)];
  view.backgroundColor = UIColor.lightGrayColor;
  [self.view addSubview:view];
  [view becomeFirstResponder];
}
@end

// A button below more levels of views than one accessibility read can return.
@interface DeepController : UIViewController
@end
@implementation DeepController
- (void)viewDidLoad {
  [super viewDidLoad];
  UIView *parent = self.view;
  for (int i = 0; i < 90; i++) {
    UIView *v = [[UIView alloc] initWithFrame:parent.bounds];
    v.accessibilityIdentifier = [NSString stringWithFormat:@"level-%d", i];
    [parent addSubview:v];
    parent = v;
  }
  UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
  [b setTitle:@"Deep" forState:UIControlStateNormal];
  b.accessibilityIdentifier = @"deep";
  b.frame = CGRectMake(100, 200, 100, 44);
  [b addTarget:self action:@selector(tapped) forControlEvents:UIControlEventTouchUpInside];
  [parent addSubview:b];
}
- (void)tapped { Log(@{@"e": @"deep"}); }
@end

// A picture as large as the screen that goes on under the tab bar, wherever that is.
@interface TabsController : UITabBarController
@end
@implementation TabsController
- (void)viewDidLoad {
  [super viewDidLoad];
  NSMutableArray *tabs = [NSMutableArray array];
  for (NSString *name in @[@"First", @"Second"]) {
    UIViewController *tab = [UIViewController new];
    tab.tabBarItem = [[UITabBarItem alloc] initWithTitle:name image:[UIImage systemImageNamed:@"star"] tag:0];
    [tabs addObject:tab];
  }
  self.viewControllers = tabs;
  UIView *first = ((UIViewController *)tabs[0]).view;
  UIScrollView *scroll = [[UIScrollView alloc] initWithFrame:first.bounds];
  scroll.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
  scroll.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;
  scroll.accessibilityIdentifier = @"scroll";
  UIButton *picture = [UIButton buttonWithType:UIButtonTypeCustom];
  picture.frame = scroll.bounds;
  picture.autoresizingMask = scroll.autoresizingMask;
  picture.backgroundColor = UIColor.systemTealColor;
  picture.accessibilityIdentifier = @"picture";
  picture.accessibilityLabel = @"Picture";
  [picture addTarget:self action:@selector(tapped:event:) forControlEvents:UIControlEventTouchUpInside];
  [scroll addSubview:picture];
  [first addSubview:scroll];
}
- (void)tapped:(UIButton *)b event:(UIEvent *)e {
  Log(@{@"e": @"picture", @"y": @([e.allTouches.anyObject locationInView:nil].y)});
}
@end

// Text cut in the middle of an emoji, as `substringToIndex:` does.
@interface BrokenController : UIViewController
@end
@implementation BrokenController
- (void)viewDidLoad {
  [super viewDidLoad];
  self.view.backgroundColor = UIColor.systemBackgroundColor;
  UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
  [b setTitle:[@"Cut \U0001F600" substringToIndex:5] forState:UIControlStateNormal];
  b.accessibilityIdentifier = @"broken";
  b.frame = CGRectMake(100, 200, 200, 44);
  [b addTarget:self action:@selector(tapped) forControlEvents:UIControlEventTouchUpInside];
  [self.view addSubview:b];
}
- (void)tapped { Log(@{@"e": @"broken"}); }
@end

// An action of this app's own in the share sheet.
@interface NoteActivity : UIActivity
@end
@implementation NoteActivity
- (UIActivityType)activityType { return @"note"; }
- (NSString *)activityTitle { return @"Make a Note"; }
- (UIImage *)activityImage { return [UIImage systemImageNamed:@"note"]; }
- (BOOL)canPerformWithActivityItems:(NSArray *)items { return YES; }
- (void)performActivity {
  Log(@{@"e": @"note"});
  [self activityDidFinish:YES];
}
@end

// Opens the screens that iOS draws in other processes. `-url` is the page that
// Safari shows.
@interface RemoteController : UIViewController <SFSafariViewControllerDelegate, ASWebAuthenticationPresentationContextProviding, PHPickerViewControllerDelegate>
@end
@implementation RemoteController {
  ASWebAuthenticationSession *_session;
}
- (void)viewDidLoad {
  [super viewDidLoad];
  self.title = @"Remote";
  self.view.backgroundColor = UIColor.systemBackgroundColor;
  UITextField *own = [[UITextField alloc] initWithFrame:CGRectMake(20, 370, 200, 40)];
  own.borderStyle = UITextBorderStyleRoundedRect;
  own.accessibilityIdentifier = @"own";
  [self.view addSubview:own];
  NSArray *names = @[@"safari", @"session", @"photos", @"share"];
  for (NSUInteger i = 0; i < names.count; i++) {
    UIButton *b = [UIButton buttonWithType:UIButtonTypeSystem];
    [b setTitle:[@"Open " stringByAppendingString:names[i]] forState:UIControlStateNormal];
    b.accessibilityIdentifier = names[i];
    b.frame = CGRectMake(20, 120 + 60 * i, 200, 44);
    [b addTarget:self action:NSSelectorFromString(names[i]) forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:b];
  }
}
- (NSURL *)page { return [NSURL URLWithString:[NSUserDefaults.standardUserDefaults stringForKey:@"url"]]; }
- (void)safari {
  SFSafariViewController *safari = [[SFSafariViewController alloc] initWithURL:[self page]];
  safari.delegate = self;
  [self presentViewController:safari animated:YES completion:nil];
}
- (void)safariViewControllerDidFinish:(SFSafariViewController *)c { Log(@{@"e": @"safari-closed"}); }
- (void)session {
  _session = [[ASWebAuthenticationSession alloc] initWithURL:[self page] callbackURLScheme:@"chasm-fixture"
      completionHandler:^(NSURL *url, NSError *error) {
        Log(@{@"e": @"session", @"url": url.absoluteString ?: @"", @"error": @(error.code)});
      }];
  _session.presentationContextProvider = self;
  _session.prefersEphemeralWebBrowserSession = [NSUserDefaults.standardUserDefaults boolForKey:@"ephemeral"];
  [_session start];
}
- (ASPresentationAnchor)presentationAnchorForWebAuthenticationSession:(ASWebAuthenticationSession *)s { return self.view.window; }
- (void)photos {
  PHPickerConfiguration *config = [PHPickerConfiguration new];
  config.selectionLimit = 2;
  PHPickerViewController *picker = [[PHPickerViewController alloc] initWithConfiguration:config];
  picker.delegate = self;
  [self presentViewController:picker animated:YES completion:nil];
}
- (void)picker:(PHPickerViewController *)picker didFinishPicking:(NSArray<PHPickerResult *> *)results {
  [picker dismissViewControllerAnimated:YES completion:nil];
  Log(@{@"e": @"picked", @"n": @(results.count)});
  for (PHPickerResult *result in results) {
    [result.itemProvider loadObjectOfClass:UIImage.class completionHandler:^(UIImage *image, NSError *error) {
      Log(@{@"e": @"photo", @"w": @(image.size.width * image.scale)});
    }];
  }
}
- (void)share {
  UIActivityViewController *share = [[UIActivityViewController alloc] initWithActivityItems:@[@"Shared text"]
                                                                      applicationActivities:@[[NoteActivity new]]];
  share.completionWithItemsHandler = ^(UIActivityType type, BOOL completed, NSArray *items, NSError *error) {
    Log(@{@"e": @"shared", @"type": type ?: @"", @"done": @(completed)});
  };
  share.popoverPresentationController.sourceView = self.view;
  share.popoverPresentationController.sourceRect = CGRectMake(20, 300, 200, 44);
  [self presentViewController:share animated:YES completion:nil];
}
@end

// The screen named by the launch argument `-screen`, by default the main one.
static UIViewController *Root(void) {
  NSDictionary *screens = @{@"touch": TouchController.class, @"web": WebController.class, @"fields": FieldsController.class, @"deep": DeepController.class, @"login": LoginController.class, @"tabs": TabsController.class, @"broken": BrokenController.class, @"remote": RemoteController.class};
  NSString *name = [NSUserDefaults.standardUserDefaults stringForKey:@"screen"];
  if ([name isEqualToString:@"shop"]) return [NSClassFromString(@"SwiftShop") performSelector:@selector(make)];
  UIViewController *gestures = [NSClassFromString(@"SwiftGestures") make:name ?: @""];
  if (gestures) return gestures;
  UIViewController *root = [[screens[name ?: @""] ?: MainController.class alloc] init];
  BOOL whole = [root isKindOfClass:TouchController.class] || [root isKindOfClass:TabsController.class];
  return whole ? root : [[UINavigationController alloc] initWithRootViewController:root];
}

@interface AppDelegate : UIResponder <UIApplicationDelegate>
@property(nonatomic) UIWindow *window;
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)o {
  NSString *path = [NSHomeDirectory() stringByAppendingPathComponent:@"Documents/log.jsonl"];
  gLog = open(path.fileSystemRepresentation, O_CREAT | O_TRUNC | O_WRONLY | O_APPEND, 0644);
  return YES;
}
@end
@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>
@property(nonatomic) UIWindow *window;
@end
@implementation SceneDelegate
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)s options:(UISceneConnectionOptions *)o {
  self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
  self.window.rootViewController = Root();
  [self.window makeKeyAndVisible];
}
- (void)scene:(UIScene *)scene openURLContexts:(NSSet<UIOpenURLContext *> *)contexts {
  Log(@{@"e": @"url", @"url": contexts.anyObject.URL.absoluteString});
  [self.window.rootViewController dismissViewControllerAnimated:YES completion:nil];
}
- (void)sceneDidBecomeActive:(UIScene *)s { Log(@{@"e": @"active"}); }
- (void)sceneDidEnterBackground:(UIScene *)s { Log(@{@"e": @"background"}); }
@end
int main(int argc, char **argv) {
  @autoreleasepool { return UIApplicationMain(argc, argv, nil, @"AppDelegate"); }
}
