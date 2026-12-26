// Shared by the parts of the guest helper, which runs inside a simulator and
// answers requests from the host over one socket (see `src/simulator/helper.rs`).
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

typedef NSDictionary<NSString *, id> *Reply;

/// A reply reporting a failure. `kind` is what the host switches on, `detail`
/// what a person reads.
Reply Failure(NSString *kind, NSString *detail);

/// Records that the runtime lacks `name`, which `capability` needs.
void Missing(NSString *capability, NSString *name);

/// `dlsym` over everything loaded, recording a missing symbol.
void *_Nullable Symbol(NSString *capability, const char *name);

// tree.m: reading and writing accessibility elements.
void TreeSetUp(void);
Reply TreeRead(void);
Reply TreeFocus(void);
Reply TreeSetValue(NSDictionary *request);

// text.m: typing through a virtual keyboard, and keyboard settings.
void TextSetUp(void);
Reply TextType(NSDictionary *request);
Reply TextLayouts(void);
Reply TextCopies(void);

NS_ASSUME_NONNULL_END
