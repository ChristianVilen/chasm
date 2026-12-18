#import <WebKit/WebKit.h>
#import <arpa/inet.h>

static bool local(NSURL *url) {
    NSString *scheme = url.scheme.lowercaseString;
    if (!([scheme isEqual:@"http"] || [scheme isEqual:@"https"]) || url.user || url.password)
        return false;
    NSString *host = url.host.lowercaseString;
    if ([host isEqual:@"localhost"] || [host isEqual:@"::1"] || [host isEqual:@"[::1]"])
        return true;
    struct in_addr ip;
    return host.length &&
           [host lengthOfBytesUsingEncoding:NSUTF8StringEncoding] == strlen(host.UTF8String) &&
           inet_pton(AF_INET, host.UTF8String, &ip) == 1 && (ntohl(ip.s_addr) >> 24) == 127;
}

bool chasm_browser_local(const char *url) { return local([NSURL URLWithString:@(url)]); }

typedef void (*Status)(void *, const char *);
typedef void (*Focused)(void *);
typedef void (*Receive)(void *, const void *, size_t, size_t, const char *);
typedef void (*Answer)(void *, bool, const char *);
typedef void (*History)(void *, bool, bool);
typedef void (*Open)(void *, const char *);

@interface ChasmBrowser : WKWebView <WKNavigationDelegate, WKUIDelegate>
@property NSUInteger generation;
@property(copy) NSURL *pendingAddress;
@property BOOL blocked;
@property(copy) void (^status)(const char *);
@property(copy) void (^focused)(void);
@property(copy) void (^history)(bool, bool);
@property(copy) void (^open)(const char *);
// Take the keys back once shown again, as they were before it hid.
@property BOOL focusWhenShown;
// Keep the keys, and the page's focus, but pass what is typed to GPUI.
@property BOOL holdingKeys;
@end

@implementation ChasmBrowser
static bool allowed(NSURL *url, BOOL mainFrame) {
    return local(url) || (!mainFrame && ([url.absoluteString isEqual:@"about:blank"] ||
                                         [url.absoluteString isEqual:@"about:srcdoc"]));
}

- (void)webView:(WKWebView *)web
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    // A new window's navigation goes on to createWebViewWithConfiguration,
    // which hands its address to chasm instead.
    if (!action.targetFrame) {
        decide(action.shouldPerformDownload ? WKNavigationActionPolicyCancel
                                            : WKNavigationActionPolicyAllow);
        return;
    }
    BOOL allow = action.targetFrame && allowed(action.request.URL, action.targetFrame.mainFrame) &&
                 !action.shouldPerformDownload;
    decide(allow ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
    if (!allow && action.targetFrame.mainFrame)
        self.status("Only local web pages can open here.");
}

- (void)webView:(WKWebView *)web
    decidePolicyForNavigationResponse:(WKNavigationResponse *)response
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    BOOL allow = response.canShowMIMEType && allowed(response.response.URL, response.forMainFrame);
    if (!allow && response.forMainFrame)
        self.blocked = YES;
    decide(allow ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
    if (!allow && response.forMainFrame)
        self.status("Cannot open this response.");
}

- (void)webView:(WKWebView *)web didStartProvisionalNavigation:(WKNavigation *)navigation {
    self.generation++;
    self.blocked = NO;
    self.status("Loading…");
}

- (void)webView:(WKWebView *)web didFinishNavigation:(WKNavigation *)navigation {
    self.pendingAddress = nil;
    self.status(NULL);
}

- (void)webView:(WKWebView *)web
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
    self.generation++;
    if (!self.blocked && error.code != NSURLErrorCancelled)
        self.status("Cannot load this page. Check the server and try again.");
}

- (void)webView:(WKWebView *)web
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
    [self webView:web didFailNavigation:navigation withError:error];
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)web {
    self.generation++;
    self.status("Page stopped. Reload to try again.");
}

- (void)webView:(WKWebView *)web
    requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
                          initiatedByFrame:(WKFrameInfo *)frame
                                      type:(WKMediaCaptureType)type
                           decisionHandler:(void (^)(WKPermissionDecision))decide {
    decide(WKPermissionDecisionDeny);
}

// No window opens: chasm shows the address here or in the system browser.
- (WKWebView *)webView:(WKWebView *)web
    createWebViewWithConfiguration:(WKWebViewConfiguration *)config
               forNavigationAction:(WKNavigationAction *)action
                    windowFeatures:(WKWindowFeatures *)features {
    const char *url = action.request.URL.absoluteString.UTF8String;
    if (url && *url)
        self.open(url);
    return nil;
}

- (void)observeValueForKeyPath:(NSString *)path
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
    self.history(self.canGoBack, self.canGoForward);
}

// A click into the page takes the keys natively, out of GPUI's sight.
- (BOOL)becomeFirstResponder {
    BOOL became = [super becomeFirstResponder];
    if (became)
        self.focused();
    return became;
}

- (BOOL)resignFirstResponder {
    BOOL resigned = [super resignFirstResponder];
    if (resigned)
        self.holdingKeys = NO;
    return resigned;
}

- (void)keyDown:(NSEvent *)event {
    if (self.holdingKeys)
        [self.superview keyDown:event];
    else
        [super keyDown:event];
}

- (void)keyUp:(NSEvent *)event {
    if (self.holdingKeys)
        [self.superview keyUp:event];
    else
        [super keyUp:event];
}

// The page's native menu includes actions that open URLs in other apps.
- (void)rightMouseDown:(NSEvent *)event {
}
@end

// Rust owns one retained view. Delegates and the status callback are detached
// before its event channel is dropped.
// `console` runs in the page's world as each of its documents starts.
void *chasm_browser_new(void *context, Status status, Focused focused, History history, Open open,
                        const char *console) {
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    config.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    [config.userContentController
        addUserScript:[[WKUserScript alloc] initWithSource:@(console)
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:YES
                                            inContentWorld:WKContentWorld.pageWorld]];
    // A page that loads before it is first shown lays out at this size.
    ChasmBrowser *web = [[ChasmBrowser alloc] initWithFrame:NSMakeRect(0, 0, 800, 600)
                                            configuration:config];
    web.navigationDelegate = web;
    web.UIDelegate = web;
    web.status = ^(const char *message) {
      status(context, message);
    };
    web.focused = ^{
      focused(context);
    };
    web.history = ^(bool back, bool forward) {
      history(context, back, forward);
    };
    web.open = ^(const char *url) {
      open(context, url);
    };
    [web addObserver:web forKeyPath:@"canGoBack" options:0 context:NULL];
    [web addObserver:web forKeyPath:@"canGoForward" options:0 context:NULL];
    web.hidden = YES;
    return (__bridge_retained void *)web;
}

bool chasm_browser_has_focus(ChasmBrowser *web) {
    NSResponder *responder = web.window.firstResponder;
    return [responder isKindOfClass:NSView.class] && [(NSView *)responder isDescendantOf:web];
}

void chasm_browser_focus(ChasmBrowser *web) {
    if (chasm_browser_has_focus(web))
        [web.window makeFirstResponder:web.superview];
}

void chasm_browser_focus_when_shown(ChasmBrowser *web) {
    web.holdingKeys = NO;
    web.focusWhenShown = YES;
}

void chasm_browser_hold_keys(ChasmBrowser *web, bool hold) {
    web.holdingKeys = hold && chasm_browser_has_focus(web);
}

void chasm_browser_hide(ChasmBrowser *web) {
    web.focusWhenShown = NO;
    web.holdingKeys = NO;
    if (!web.hidden) {
        web.generation++;
        chasm_browser_focus(web);
        web.hidden = YES;
    }
}

void chasm_browser_drop(void *owned) {
    ChasmBrowser *web = (__bridge_transfer ChasmBrowser *)owned;
    chasm_browser_hide(web);
    web.navigationDelegate = nil;
    web.UIDelegate = nil;
    web.status = ^(const char *message) {
      (void)message;
    };
    web.focused = ^{
    };
    [web removeObserver:web forKeyPath:@"canGoBack"];
    [web removeObserver:web forKeyPath:@"canGoForward"];
    web.history = ^(bool back, bool forward) {
      (void)back, (void)forward;
    };
    web.open = ^(const char *url) {
      (void)url;
    };
    [web stopLoading];
    [web removeFromSuperview];
}

void chasm_browser_show(ChasmBrowser *web, NSView *view, float x, float y, float w, float h) {
    if (web.superview != view)
        [view addSubview:web];
    NSRect frame = NSMakeRect(x, view.isFlipped ? y : NSHeight(view.bounds) - y - h, w, h);
    if (!NSEqualRects(frame, web.frame)) {
        web.generation++;
        web.frame = frame;
    }
    web.hidden = NO;
    if (web.focusWhenShown) {
        web.focusWhenShown = NO;
        [web.window makeFirstResponder:web];
    }
}

// The committed page's address, copied into buf with its NUL. False when no
// local page is committed or the address doesn't fit.
bool chasm_browser_url(ChasmBrowser *web, char *buf, size_t len) {
    NSURL *url = web.URL;
    const char *text = url.absoluteString.UTF8String;
    if (!text || !local(url) || strlen(text) >= len)
        return false;
    memcpy(buf, text, strlen(text) + 1);
    return true;
}

void chasm_browser_load(ChasmBrowser *web, const char *address) {
    if (!address && !web.pendingAddress) {
        [web reload];
        return;
    }
    NSURL *url = address ? [NSURL URLWithString:@(address)] : web.pendingAddress;
    if (local(url)) {
        web.pendingAddress = url;
        [web loadRequest:[NSURLRequest requestWithURL:url]];
    }
}

// Goes one page back in the page's history, or forward, giving up an
// address still on its way.
void chasm_browser_go(ChasmBrowser *web, bool forward) {
    if (forward ? !web.canGoForward : !web.canGoBack)
        return;
    web.pendingAddress = nil;
    if (forward)
        [web goForward];
    else
        [web goBack];
}

static void deliver(NSImage *image, NSString *layout, void *token, Receive receive) {
    CGImageRef cg = [image CGImageForProposedRect:NULL context:nil hints:nil];
    if (!cg)
        return receive(token, NULL, 0, 0, NULL);
    size_t w = CGImageGetWidth(cg), h = CGImageGetHeight(cg);
    if (!w || !h || w > 16000000 / h)
        return receive(token, NULL, 0, 0, NULL);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx = CGBitmapContextCreate(
        NULL, w, h, 8, w * 4, space, kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst);
    CGColorSpaceRelease(space);
    if (!ctx)
        return receive(token, NULL, 0, 0, NULL);
    CGContextDrawImage(ctx, CGRectMake(0, 0, w, h), cg);
    receive(token, CGBitmapContextGetData(ctx), w, h, layout.UTF8String);
    CGContextRelease(ctx);
}

void chasm_browser_freeze(ChasmBrowser *web, const char *script, void *token, Receive receive) {
    if (web.hidden || web.loading || web.pendingAddress || !local(web.URL))
        return receive(token, NULL, 0, 0, NULL);
    NSUInteger generation = web.generation;
    NSString *read = @(script);
    WKContentWorld *world = WKContentWorld.defaultClientWorld;
    [web evaluateJavaScript:read
                    inFrame:nil
             inContentWorld:world
          completionHandler:^(id before, NSError *error) {
            if (error || generation != web.generation || ![before isKindOfClass:NSString.class])
                return receive(token, NULL, 0, 0, NULL);
            [web takeSnapshotWithConfiguration:nil
                             completionHandler:^(NSImage *image, NSError *error) {
                               if (error || generation != web.generation)
                                   return receive(token, NULL, 0, 0, NULL);
                               [web evaluateJavaScript:read
                                               inFrame:nil
                                        inContentWorld:world
                                     completionHandler:^(id after, NSError *error) {
                                       if (error || generation != web.generation ||
                                           ![before isEqual:after])
                                           return receive(token, NULL, 0, 0, NULL);
                                       deliver(image, before, token, receive);
                                     }];
                             }];
          }];
}

// Runs `body` as an async function in the page's world, or else in chasm's
// own, and answers once with its string result or an error. A committed
// local page is required.
void chasm_browser_call(ChasmBrowser *web, const char *body, bool page, void *token, Answer answer) {
    if (!local(web.URL))
        return answer(token, false, "The browser shows no local page.");
    WKContentWorld *world = page ? WKContentWorld.pageWorld : WKContentWorld.defaultClientWorld;
    [web callAsyncJavaScript:@(body)
                   arguments:nil
                     inFrame:nil
              inContentWorld:world
           completionHandler:^(id result, NSError *error) {
             if (error) {
                 NSString *message = error.userInfo[@"WKJavaScriptExceptionMessage"]
                                         ?: error.localizedDescription;
                 return answer(token, false, message.UTF8String ?: "The script failed.");
             }
             if (![result isKindOfClass:NSString.class])
                 return answer(token, false, "The script returned no text.");
             answer(token, true, [(NSString *)result UTF8String] ?: "");
           }];
}
