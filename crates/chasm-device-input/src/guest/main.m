// The helper's process: one JSON request per line on stdin, one JSON reply per
// line on stdout, answered in order.
//
// It lives exactly as long as the host holds the other end of its stdin. A
// separate thread watches for the end of input, so the process also ends while
// an accessibility call is blocked in an unresponsive app.
#import "helper.h"

#import <dlfcn.h>
#import <signal.h>
#import <unistd.h>

static NSMutableArray<NSDictionary *> *gMissing;

Reply Failure(NSString *kind, NSString *detail) {
  return @{@"error": @{@"kind": kind, @"detail": detail}};
}

void Missing(NSString *capability, NSString *name) {
  [gMissing addObject:@{@"capability": capability, @"name": name}];
}

void *Symbol(NSString *capability, const char *name) {
  void *found = dlsym(RTLD_DEFAULT, name);
  if (!found) Missing(capability, @(name));
  return found;
}

static Reply Hello(void) {
  return @{
    @"build": @CHASM_HELPER_BUILD,
    @"missing": gMissing,
  };
}

static Reply Answer(NSDictionary *request) {
  NSString *op = request[@"op"];
  if ([op isEqual:@"tree"]) return TreeRead();
  if ([op isEqual:@"focus"]) return TreeFocus();
  if ([op isEqual:@"set-value"]) return TreeSetValue(request);
  if ([op isEqual:@"type"]) return TextType(request);
  if ([op isEqual:@"layouts"]) return TextLayouts();
  if ([op isEqual:@"copies"]) return TextCopies();
  return Failure(@"unknown-op", [NSString stringWithFormat:@"no operation %@", op]);
}

// `value` with U+FFFD for each half of a character without its other half, as
// `substringToIndex:` leaves of an emoji. JSON can't hold one.
static id Mended(id value) {
  if ([value isKindOfClass:NSDictionary.class]) {
    NSMutableDictionary *mended = [NSMutableDictionary dictionary];
    for (id key in value) mended[key] = Mended(value[key]);
    return mended;
  }
  if ([value isKindOfClass:NSArray.class]) {
    NSMutableArray *mended = [NSMutableArray array];
    for (id item in value) [mended addObject:Mended(item)];
    return mended;
  }
  if (![value isKindOfClass:NSString.class]) return value;
  NSMutableString *mended = [value mutableCopy];
  for (NSUInteger i = 0; i < mended.length; i++) {
    unichar c = [mended characterAtIndex:i];
    if (!CFStringIsSurrogateHighCharacter(c) && !CFStringIsSurrogateLowCharacter(c)) continue;
    if (CFStringIsSurrogateHighCharacter(c) && i + 1 < mended.length &&
        CFStringIsSurrogateLowCharacter([mended characterAtIndex:i + 1])) {
      i++;
    } else {
      [mended replaceCharactersInRange:NSMakeRange(i, 1) withString:@"\uFFFD"];
    }
  }
  return mended;
}

static void WriteLine(Reply reply) {
  NSError *error = nil;
  NSData *json = [NSJSONSerialization dataWithJSONObject:reply options:0 error:&error];
  if (!json) json = [NSJSONSerialization dataWithJSONObject:Mended(reply) options:0 error:&error];
  NSMutableData *line = [json mutableCopy];
  if (!line) {
    line = [[NSJSONSerialization dataWithJSONObject:Failure(@"unencodable", error.localizedDescription ?: @"")
                                            options:0 error:nil] mutableCopy];
  }
  [line appendBytes:"\n" length:1];
  const char *bytes = line.bytes;
  size_t left = line.length;
  while (left > 0) {
    ssize_t written = write(STDOUT_FILENO, bytes, left);
    if (written < 0 && errno == EINTR) continue;
    if (written <= 0) _exit(0);
    bytes += written;
    left -= (size_t)written;
  }
}

static void ServeLine(NSData *line) {
  @autoreleasepool {
    Reply reply;
    @try {
      id request = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
      reply = [request isKindOfClass:NSDictionary.class] ? Answer(request) : Failure(@"bad-request", @"not a JSON object");
    } @catch (NSException *exception) {
      reply = Failure(@"exception", exception.description ?: exception.name);
    }
    WriteLine(reply);
  }
}

static void ReadRequests(void) {
  char *line = NULL;
  size_t capacity = 0;
  ssize_t length;
  while ((length = getline(&line, &capacity, stdin)) > 0) {
    NSData *data = [NSData dataWithBytes:line length:(NSUInteger)length];
    dispatch_async(dispatch_get_main_queue(), ^{ ServeLine(data); });
  }
  _exit(0);
}

int main(void) {
  signal(SIGPIPE, SIG_IGN);
  @autoreleasepool {
    gMissing = [NSMutableArray array];
    @try {
      TreeSetUp();
      TextSetUp();
    } @catch (NSException *exception) {
      Missing(@"helper", exception.description ?: exception.name);
    }
    WriteLine(Hello());
    [NSThread detachNewThreadWithBlock:^{ ReadRequests(); }];
  }
  dispatch_main();
}
