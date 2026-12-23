// The iOS implementation of rift_native.h: UIKit and the shared part.
//
// UIApplicationMain does not return, so it runs on the stack of the event loop. rn_open starts it
// and comes back when the window is on the screen.
#import <UIKit/UIKit.h>
#import "rift_native_apple.h"

@interface RNView : UIView <UITextInput, UIGestureRecognizerDelegate, UIEditMenuInteractionDelegate>
@end

// Turns a finger, or a trackpad, into a scroll distance with the momentum of the system. It is
// not on the screen: the view has its gesture.
@interface RNScroller : UIScrollView <UIScrollViewDelegate>
@property(nonatomic) CFTimeInterval movedAt; // the time of the last scroll
@end

static UIWindow *g_window;
static RNView *g_view;
static RNScroller *g_scroller;
static UIEditMenuInteraction *g_edit_menu;
static double g_keyboard; // how much of the view the keyboard covers
static bool g_background;
static NSArray<UIKeyCommand *> *g_commands;
static NSString *g_pasted; // what the user pasted, until the app reads the clipboard

static CGSize content_size(void) { return g_view.bounds.size; }
static bool can_draw(void) { return !g_background; }
static bool resizes(void) { return false; }
static NSArray<NSNumber *> *content_insets(void) {
    UIEdgeInsets safe = g_view.safeAreaInsets;
    return @[ @(safe.top), @(safe.right), @(MAX(safe.bottom, g_keyboard)), @(safe.left) ];
}

// ---- The app ----

@interface RNSceneDelegate : UIResponder <UIWindowSceneDelegate>
@property(nonatomic, strong) UIWindow *window;
@end

@interface RNAppDelegate : UIResponder <UIApplicationDelegate>
@end

static void run_event_loop(void) {
    char name[] = "app";
    char *arguments[] = {name, NULL};
    UIApplicationMain(1, arguments, nil, NSStringFromClass(RNAppDelegate.class));
    abort(); // it does not return
}

@implementation RNAppDelegate
- (UISceneConfiguration *)application:(UIApplication *)application
    configurationForConnectingSceneSession:(UISceneSession *)session
                                   options:(UISceneConnectionOptions *)options {
    (void)application, (void)options;
    UISceneConfiguration *made = [UISceneConfiguration configurationWithName:nil sessionRole:session.role];
    made.delegateClass = RNSceneDelegate.class;
    return made;
}
@end

// Gives control to the app until it waits for its next frame, so that it can save its state
// before the system stops the process.
static void enter_background(void) {
    g_background = true;
    add_event(@[ @"focus", @NO ]);
    add_event(@[ @"background" ]);
    give_back(@"frame");
}

@interface RNController : UIViewController
@end

@implementation RNController
- (void)loadView { self.view = g_view; }
- (UIStatusBarStyle)preferredStatusBarStyle { return UIStatusBarStyleDefault; }
@end

@implementation RNSceneDelegate
- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)options {
    (void)session, (void)options;
    if (g_window || ![scene isKindOfClass:UIWindowScene.class]) return;
    g_view = [[RNView alloc] initWithFrame:((UIWindowScene *)scene).coordinateSpace.bounds];
    g_window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    g_window.rootViewController = [RNController new];
    self.window = g_window;
    [g_window makeKeyAndVisible];
    [g_window layoutIfNeeded];
    [g_view becomeFirstResponder];
    give_back(@"opened");
}
- (void)sceneDidEnterBackground:(UIScene *)scene {
    (void)scene;
    enter_background();
}
- (void)sceneWillEnterForeground:(UIScene *)scene {
    (void)scene;
    g_background = false;
    if (g_layer) add_event(@[ @"resize" ]);
}
- (void)sceneDidBecomeActive:(UIScene *)scene {
    (void)scene;
    if (g_layer) add_event(@[ @"focus", @YES ]);
}
@end

// ---- Text positions ----

// A position counts UTF-16 units from the start of the text.
@interface RNPosition : UITextPosition
@property(nonatomic) NSUInteger at;
@end
@implementation RNPosition
+ (instancetype)at:(NSUInteger)at {
    RNPosition *made = [self new];
    made.at = at;
    return made;
}
@end

@interface RNRange : UITextRange
@property(nonatomic) NSRange range;
@end
@implementation RNRange
+ (instancetype)of:(NSRange)range {
    RNRange *made = [self new];
    made.range = range;
    return made;
}
- (UITextPosition *)start { return [RNPosition at:self.range.location]; }
- (UITextPosition *)end { return [RNPosition at:NSMaxRange(self.range)]; }
- (BOOL)isEmpty { return self.range.length == 0; }
@end

// The keyboard reads the text right after it changed it, and the app gets the change with its next
// frame. So g_input_text and g_input_selection change here first. When the app does not agree, it
// says so with rn_text_input, or its text of before comes back at the next frame.
static NSString *g_told_text;
static NSRange g_told_selection;
static int64_t g_input_kind; // RN_KEYS and the others of rn_text_input
static bool g_input_field;   // the app has a text field on the screen, and not only a place for typed text
static bool g_changed;     // the text changed here after the last rn_text_input
static bool g_input_ends;  // the app has no place for typed text now
static bool g_other_input; // the app has another place for typed text now

static void show_input(NSString *text, NSRange selection) {
    bool same_text = [text isEqual:g_input_text], same_place = NSEqualRanges(selection, g_input_selection);
    if (same_text && same_place) return;
    if (!same_text) {
        g_marked = nil;
        [g_view.inputDelegate textWillChange:g_view];
    }
    [g_view.inputDelegate selectionWillChange:g_view];
    g_input_text = text;
    g_input_selection = selection;
    [g_view.inputDelegate selectionDidChange:g_view];
    if (!same_text) [g_view.inputDelegate textDidChange:g_view];
}

static bool g_menu_waits; // the menu to cut and paste shows when the app has the events of a touch
static CGPoint g_menu_at;

static void before_wait(void) {
    if (g_menu_waits && g_events.count == 0) {
        g_menu_waits = false;
        if (g_input_on && (!g_input_field || g_input_selection.length > 0)) {
            UIEditMenuConfiguration *menu = [UIEditMenuConfiguration configurationWithIdentifier:nil sourcePoint:g_menu_at];
            dispatch_async(dispatch_get_main_queue(), ^{ [g_edit_menu presentEditMenuWithConfiguration:menu]; });
        }
    }
    if (g_input_ends) {
        g_input_ends = g_changed = false;
        g_input_on = g_input_field = false;
        g_input_kind = RN_KEYS;
        show_input(@"", NSMakeRange(0, 0));
        g_other_input = true;
    }
    // The app has events that it did not see when UIKit typed keys during the lines below.
    if (g_changed && g_input_on && g_events.count == 0) {
        g_changed = false;
        show_input(g_told_text, g_told_selection);
    }
    // Here and not in rn_text_input, because UIKit types the keys that wait during this call, and
    // the app goes from one place to another with rn_text_input_end and rn_text_input. The view
    // stays the first responder with no place for text, for the shortcuts of a keyboard with keys.
    if (g_other_input) {
        g_other_input = false;
        if (!g_view.isFirstResponder) [g_view becomeFirstResponder];
        [g_view reloadInputViews];
    }
}

static NSRange marked_range(void) { return NSMakeRange(g_marked_at, g_marked.length); }

// Replaces a part of the text here.
static void change(NSRange part, NSString *text) {
    part = NSIntersectionRange(part, NSMakeRange(0, g_input_text.length));
    g_input_text = [g_input_text stringByReplacingCharactersInRange:part withString:text];
    g_input_selection = NSMakeRange(part.location + text.length, 0);
    g_changed = true;
}

// ---- Keys ----

// The numbers of the keys that type no character, as on a Mac keyboard.
static int mac_key(UIKeyboardHIDUsage usage) {
    switch (usage) {
    case UIKeyboardHIDUsageKeyboardReturnOrEnter: return 36;
    case UIKeyboardHIDUsageKeypadEnter: return 76;
    case UIKeyboardHIDUsageKeyboardTab: return 48;
    case UIKeyboardHIDUsageKeyboardDeleteOrBackspace: return 51;
    case UIKeyboardHIDUsageKeyboardEscape: return 53;
    case UIKeyboardHIDUsageKeyboardHome: return 115;
    case UIKeyboardHIDUsageKeyboardPageUp: return 116;
    case UIKeyboardHIDUsageKeyboardDeleteForward: return 117;
    case UIKeyboardHIDUsageKeyboardEnd: return 119;
    case UIKeyboardHIDUsageKeyboardPageDown: return 121;
    case UIKeyboardHIDUsageKeyboardLeftArrow: return 123;
    case UIKeyboardHIDUsageKeyboardRightArrow: return 124;
    case UIKeyboardHIDUsageKeyboardDownArrow: return 125;
    case UIKeyboardHIDUsageKeyboardUpArrow: return 126;
    default: return -1;
    }
}

static NSNumber *modifier_bits(UIKeyModifierFlags f) {
    return @((f & UIKeyModifierShift ? 1 : 0) | (f & UIKeyModifierControl ? 2 : 0) |
             (f & UIKeyModifierAlternate ? 4 : 0) | (f & UIKeyModifierCommand ? 8 : 0));
}

static void press_key(int code, NSString *text, UIKeyModifierFlags modifiers, bool repeat) {
    add_event(@[ @"key_down", @(code), text, modifier_bits(modifiers), @(repeat) ]);
}

// The names of a key and its modifiers, such as Command+Shift+z.
static UIKeyCommand *key_command(NSDictionary *item) {
    NSDictionary<NSString *, NSNumber *> *names = @{
        @"Command" : @(UIKeyModifierCommand), @"Control" : @(UIKeyModifierControl),
        @"Option" : @(UIKeyModifierAlternate), @"Shift" : @(UIKeyModifierShift),
    };
    NSArray<NSString *> *parts = [item[@"shortcut"] componentsSeparatedByString:@"+"];
    UIKeyModifierFlags flags = 0;
    for (NSUInteger i = 0; i + 1 < parts.count; i++) {
        if (!names[parts[i]]) return nil;
        flags |= names[parts[i]].integerValue;
    }
    NSString *key = parts.lastObject;
    if ([key isEqual:@"Backspace"]) key = @"\b";
    if (key.length != 1) return nil;
    UIKeyCommand *made = [UIKeyCommand commandWithTitle:item[@"title"]
                                                  image:nil
                                                 action:@selector(menuItemPicked:)
                                                  input:key
                                          modifierFlags:flags
                                           propertyList:item[@"id"]];
    made.wantsPriorityOverSystemBehavior = YES;
    if (![item[@"enabled"] boolValue]) made.attributes = UIMenuElementAttributesDisabled;
    if ([item[@"checked"] boolValue]) made.state = UIMenuElementStateOn;
    return made;
}

// ---- The view ----

@implementation RNScroller {
    CGPoint _last;
    CGPoint _held; // where the finger was, while the content goes on without it
    // Whether this scroll goes in one direction only. directionalLockEnabled is not for this: it
    // keeps the direction of a scroll for the next one, when that one starts before the content rests.
    bool _starts, _only_x, _only_y;
}
// Makes room for the next scroll. This move of the content is no scroll.
- (void)centre {
    _last = CGPointMake(self.contentSize.width / 2, self.contentSize.height / 2);
    self.contentOffset = _last;
}
- (void)scrollViewDidScroll:(UIScrollView *)scroller {
    CGPoint now = scroller.contentOffset, before = _last;
    if (CGPointEqualToPoint(now, before)) return;
    _last = now;
    self.movedAt = CACurrentMediaTime();
    double dx = before.x - now.x, dy = before.y - now.y;
    if (_starts) {
        _starts = false;
        _only_x = fabs(dx) > 1.5 * fabs(dy);
        _only_y = fabs(dy) > 1.5 * fabs(dx);
    }
    if (scroller.panGestureRecognizer.numberOfTouches > 0) _held = [scroller.panGestureRecognizer locationInView:g_view];
    add_event(@[ @"scroll", @(_held.x), @(_held.y), @(_only_y ? 0.0 : dx), @(_only_x ? 0.0 : dy) ]);
}
- (void)scrollViewWillBeginDragging:(UIScrollView *)scroller {
    (void)scroller;
    _starts = true;
}
- (void)scrollViewDidEndDecelerating:(UIScrollView *)scroller {
    (void)scroller;
    [self centre];
}
- (void)scrollViewDidEndDragging:(UIScrollView *)scroller willDecelerate:(BOOL)goes_on {
    (void)scroller;
    if (!goes_on) [self centre];
}
@end

@implementation RNView {
    NSTimeInterval _tapped_at;
    CGPoint _tapped;
    NSInteger _taps;
    NSTimer *_repeat;
    UIKey *_repeated;
    bool _stopped_scroll;
}
@synthesize inputDelegate, markedTextStyle;

+ (Class)layerClass { return CAMetalLayer.class; }

- (instancetype)initWithFrame:(CGRect)frame {
    if (!(self = [super initWithFrame:frame])) return nil;
    g_view = self;
    g_layer = (CAMetalLayer *)self.layer;
    set_up_layer(g_layer);
    self.opaque = YES;
    self.multipleTouchEnabled = NO;
    // No bar with shortcuts at the bottom of an iPad.
    self.inputAssistantItem.leadingBarButtonGroups = @[];
    self.inputAssistantItem.trailingBarButtonGroups = @[];

    g_scroller = [[RNScroller alloc] initWithFrame:self.bounds];
    g_scroller.delegate = g_scroller;
    g_scroller.contentSize = CGSizeMake(4e6, 4e6);
    g_scroller.scrollsToTop = NO;
    g_scroller.panGestureRecognizer.allowedScrollTypesMask = UIScrollTypeMaskAll;
    [g_scroller centre];
    [self addGestureRecognizer:g_scroller.panGestureRecognizer];

    UITapGestureRecognizer *tap = [[UITapGestureRecognizer alloc] initWithTarget:self action:@selector(tapped:)];
    [self addGestureRecognizer:tap];
    UILongPressGestureRecognizer *hold = [[UILongPressGestureRecognizer alloc] initWithTarget:self action:@selector(held:)];
    hold.minimumPressDuration = 0.35;
    [self addGestureRecognizer:hold];
    [self addGestureRecognizer:[[UIHoverGestureRecognizer alloc] initWithTarget:self action:@selector(hovered:)]];
    g_edit_menu = [[UIEditMenuInteraction alloc] initWithDelegate:self];
    [self addInteraction:g_edit_menu];

    [NSNotificationCenter.defaultCenter addObserver:self
                                           selector:@selector(keyboardMoves:)
                                               name:UIKeyboardWillChangeFrameNotification
                                             object:nil];
    return self;
}

- (void)layoutSubviews {
    [super layoutSubviews];
    g_scroller.frame = self.bounds;
    fit_layer(self.window.screen.nativeScale ?: self.traitCollection.displayScale);
}
- (void)safeAreaInsetsDidChange {
    [super safeAreaInsetsDidChange];
    add_event(@[ @"resize" ]);
}
- (void)traitCollectionDidChange:(UITraitCollection *)before {
    [super traitCollectionDidChange:before];
    bool dark = self.traitCollection.userInterfaceStyle == UIUserInterfaceStyleDark;
    add_event(@[ @"dark", @(dark) ]);
}
- (void)keyboardMoves:(NSNotification *)n {
    CGRect screen = [n.userInfo[UIKeyboardFrameEndUserInfoKey] CGRectValue];
    CGRect here = CGRectIntersection([self convertRect:screen fromView:nil], self.bounds);
    g_keyboard = CGRectIsNull(here) ? 0 : here.size.height;
    add_event(@[ @"resize" ]);
}
- (void)tick:(CADisplayLink *)link {
    (void)link;
    give_back(@"frame");
}

// ---- Fingers ----

- (void)touchesBegan:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
    [super touchesBegan:touches withEvent:event];
    // A touch stops content that goes on after a scroll, and does nothing else. The scroll view has
    // stopped it already.
    _stopped_scroll = CACurrentMediaTime() - g_scroller.movedAt < 0.05;
}
- (void)pointer:(NSString *)kind at:(CGPoint)p clicks:(NSInteger)clicks modifiers:(UIKeyModifierFlags)modifiers {
    add_event(@[ kind, @(p.x), @(p.y), @0, @(clicks), modifier_bits(modifiers) ]);
}
- (void)tapped:(UITapGestureRecognizer *)tap {
    if (_stopped_scroll) {
        _stopped_scroll = false;
        return;
    }
    CGPoint at = [tap locationInView:self];
    NSTimeInterval now = CACurrentMediaTime();
    bool again = now - _tapped_at < 0.4 && hypot(at.x - _tapped.x, at.y - _tapped.y) < 24;
    _taps = again ? _taps + 1 : 1;
    _tapped_at = now;
    _tapped = at;
    [g_edit_menu dismissMenu];
    if (!self.isFirstResponder) [self becomeFirstResponder];
    [self pointer:@"down" at:at clicks:_taps modifiers:tap.modifierFlags];
    [self pointer:@"up" at:at clicks:_taps modifiers:tap.modifierFlags];
    // Two taps select a word in a field.
    g_menu_waits = _taps == 2 && g_input_field;
    g_menu_at = at;
}
// A finger that stays selects, as the pointer of a mouse does.
- (void)held:(UILongPressGestureRecognizer *)hold {
    CGPoint at = [hold locationInView:self];
    switch (hold.state) {
    case UIGestureRecognizerStateBegan:
        [[[UISelectionFeedbackGenerator alloc] init] selectionChanged];
        [g_edit_menu dismissMenu];
        [self pointer:@"down" at:at clicks:1 modifiers:hold.modifierFlags];
        break;
    case UIGestureRecognizerStateChanged:
        add_event(@[ @"move", @(at.x), @(at.y) ]);
        break;
    case UIGestureRecognizerStateEnded:
    case UIGestureRecognizerStateCancelled:
        [self pointer:@"up" at:at clicks:1 modifiers:hold.modifierFlags];
        g_menu_waits = true;
        g_menu_at = at;
        break;
    default:
        break;
    }
}
- (void)hovered:(UIHoverGestureRecognizer *)hover {
    CGPoint at = [hover locationInView:self];
    bool over = hover.state == UIGestureRecognizerStateBegan || hover.state == UIGestureRecognizerStateChanged;
    add_event(over ? @[ @"move", @(at.x), @(at.y) ] : @[ @"leave" ]);
}

// ---- The menu to cut, copy, and paste ----

- (BOOL)canPerformAction:(SEL)action withSender:(id)sender {
    (void)sender;
    if (action == @selector(menuItemPicked:)) return YES;
    if (!g_input_on) return NO;
    if (action == @selector(paste:)) return UIPasteboard.generalPasteboard.hasStrings;
    if (action == @selector(cut:) || action == @selector(copy:)) return !g_input_field || g_input_selection.length > 0;
    return action == @selector(selectAll:) && g_input_text.length > g_input_selection.length;
}
- (void)cut:(id)sender { (void)sender, press_key(0, @"x", UIKeyModifierCommand, false); }
- (void)copy:(id)sender { (void)sender, press_key(0, @"c", UIKeyModifierCommand, false); }
- (void)selectAll:(id)sender { (void)sender, press_key(0, @"a", UIKeyModifierCommand, false); }
- (void)paste:(id)sender {
    (void)sender;
    // The system lets the app read the clipboard with no question only while it calls this.
    g_pasted = UIPasteboard.generalPasteboard.string;
    press_key(0, @"v", UIKeyModifierCommand, false);
}
- (NSArray<UIKeyCommand *> *)keyCommands { return g_commands; }
- (void)menuItemPicked:(UICommand *)item { add_event(@[ @"menu", item.propertyList ]); }

// ---- A keyboard with keys ----

- (BOOL)canBecomeFirstResponder { return YES; }

// Whether the app gets the key itself. The other keys type text through UITextInput.
static bool is_command(UIKey *key) {
    if (key.modifierFlags & (UIKeyModifierCommand | UIKeyModifierControl)) return key.charactersIgnoringModifiers.length > 0;
    int code = mac_key(key.keyCode);
    if (code < 0 || g_marked) return false;
    // UITextInput does not say that Shift is down for these.
    return (code != 51 && code != 36) || (key.modifierFlags & (UIKeyModifierShift | UIKeyModifierAlternate));
}
static void press(UIKey *key, bool repeat) {
    int code = mac_key(key.keyCode);
    press_key(MAX(code, 0), code < 0 ? key.charactersIgnoringModifiers : @"", key.modifierFlags, repeat);
}
- (void)stopRepeat {
    [_repeat invalidate];
    _repeat = nil;
    _repeated = nil;
}
- (void)pressesBegan:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
    NSMutableSet<UIPress *> *others = [NSMutableSet new];
    for (UIPress *each in presses) {
        if (!each.key || !is_command(each.key)) {
            [others addObject:each];
            continue;
        }
        press(each.key, false);
        [self stopRepeat];
        UIKey *key = _repeated = each.key;
        _repeat = [[NSTimer alloc] initWithFireDate:[NSDate dateWithTimeIntervalSinceNow:0.4]
                                           interval:0.05
                                            repeats:YES
                                              block:^(NSTimer *timer) {
                                                  (void)timer;
                                                  press(key, true);
                                              }];
        [NSRunLoop.mainRunLoop addTimer:_repeat forMode:NSRunLoopCommonModes];
    }
    if (others.count) [super pressesBegan:others withEvent:event];
}
- (void)pressesEnded:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
    for (UIPress *each in presses)
        if (each.key && each.key.keyCode == _repeated.keyCode) [self stopRepeat];
    [super pressesEnded:presses withEvent:event];
}
- (void)pressesCancelled:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
    [self stopRepeat];
    [super pressesCancelled:presses withEvent:event];
}

// ---- UITextInput ----

// A place for typed text that is not a field shows no keyboard on the screen, and gets the keys of
// a keyboard with keys.
- (UIView *)inputView { return g_input_field ? nil : [UIView new]; }
- (BOOL)hasText { return YES; }
- (UITextAutocorrectionType)autocorrectionType { return UITextAutocorrectionTypeNo; }
- (UITextAutocapitalizationType)autocapitalizationType {
    return g_input_kind == RN_LINES ? UITextAutocapitalizationTypeSentences : UITextAutocapitalizationTypeNone;
}
- (BOOL)isSecureTextEntry { return g_input_kind == RN_SECRET; }
- (UITextSpellCheckingType)spellCheckingType { return UITextSpellCheckingTypeNo; }
- (UITextSmartQuotesType)smartQuotesType { return UITextSmartQuotesTypeNo; }
- (UITextSmartDashesType)smartDashesType { return UITextSmartDashesTypeNo; }
- (UITextSmartInsertDeleteType)smartInsertDeleteType { return UITextSmartInsertDeleteTypeNo; }

- (void)insertText:(NSString *)text {
    if ([text isEqual:@"\n"]) {
        [self unmarkText];
        press_key(36, @"\r", 0, false);
        return;
    }
    if ([text isEqual:@"\t"]) {
        press_key(48, @"", 0, false);
        return;
    }
    if (!g_input_on) return;
    NSRange part = g_marked ? marked_range() : g_input_selection;
    add_text_event(@[ @"text", text ], NSMakeRange(NSNotFound, 0));
    g_marked = nil;
    change(part, text);
}
- (void)deleteBackward {
    if (!g_input_on || !g_input_field || g_marked || (!g_input_selection.length && !g_input_selection.location)) {
        if (g_marked) {
            NSRange last = [g_marked rangeOfComposedCharacterSequenceAtIndex:g_marked.length - 1];
            [self setMarkedText:[g_marked substringToIndex:last.location] selectedRange:NSMakeRange(last.location, 0)];
        } else {
            press_key(51, @"", 0, false);
        }
        return;
    }
    // The app removes the character before the caret by its own rules, which are those of UIKit
    // for each text that a keyboard types.
    NSRange part = g_input_selection.length
                       ? g_input_selection
                       : [g_input_text rangeOfComposedCharacterSequenceAtIndex:g_input_selection.location - 1];
    press_key(51, @"", 0, false);
    change(part, @"");
}
- (NSString *)textInRange:(UITextRange *)range {
    NSRange part = NSIntersectionRange(((RNRange *)range).range, NSMakeRange(0, g_input_text.length));
    return [g_input_text ?: @"" substringWithRange:part];
}
- (void)replaceRange:(UITextRange *)range withText:(NSString *)text {
    if (!g_input_on) return;
    NSRange part = ((RNRange *)range).range;
    [self unmarkText];
    add_text_event(@[ @"text", text ], part);
    change(part, text);
}
- (UITextRange *)selectedTextRange {
    return g_input_on ? [RNRange of:g_input_selection] : nil;
}
- (void)setSelectedTextRange:(UITextRange *)range {
    if (!g_input_on || !g_input_field || !range) return;
    NSRange part = ((RNRange *)range).range;
    if (NSEqualRanges(part, g_input_selection)) return;
    [self unmarkText];
    g_input_selection = part;
    g_changed = true;
    add_event(@[ @"select", @(points_of(g_input_text, part.location)), @(points_of(g_input_text, NSMaxRange(part))) ]);
}
- (UITextRange *)markedTextRange { return g_marked ? [RNRange of:marked_range()] : nil; }
- (void)setMarkedText:(NSString *)text selectedRange:(NSRange)selected {
    if (!g_input_on) return;
    text = text ?: @"";
    NSRange part = g_marked ? marked_range() : g_input_selection;
    add_text_event(@[ @"compose", text, @(points_of(text, selected.location)), @(points_of(text, NSMaxRange(selected))) ],
                   NSMakeRange(NSNotFound, 0));
    change(part, text);
    g_marked_at = part.location;
    g_marked = text.length ? [text copy] : nil;
    g_input_selection = NSMakeRange(part.location + selected.location, selected.length);
}
- (void)unmarkText {
    if (g_marked) add_text_event(@[ @"text", g_marked ], NSMakeRange(NSNotFound, 0));
    g_marked = nil;
}
- (UITextPosition *)beginningOfDocument { return [RNPosition at:0]; }
- (UITextPosition *)endOfDocument { return [RNPosition at:g_input_text.length]; }
- (UITextRange *)textRangeFromPosition:(UITextPosition *)from toPosition:(UITextPosition *)to {
    NSUInteger a = ((RNPosition *)from).at, b = ((RNPosition *)to).at;
    return [RNRange of:NSMakeRange(MIN(a, b), MAX(a, b) - MIN(a, b))];
}
- (UITextPosition *)positionFromPosition:(UITextPosition *)position offset:(NSInteger)offset {
    NSInteger at = (NSInteger)((RNPosition *)position).at + offset;
    return at < 0 || at > (NSInteger)g_input_text.length ? nil : [RNPosition at:(NSUInteger)at];
}
- (UITextPosition *)positionFromPosition:(UITextPosition *)position
                             inDirection:(UITextLayoutDirection)direction
                                  offset:(NSInteger)offset {
    bool back = direction == UITextLayoutDirectionLeft || direction == UITextLayoutDirectionUp;
    return [self positionFromPosition:position offset:back ? -offset : offset];
}
- (NSComparisonResult)comparePosition:(UITextPosition *)a toPosition:(UITextPosition *)b {
    return [@(((RNPosition *)a).at) compare:@(((RNPosition *)b).at)];
}
- (NSInteger)offsetFromPosition:(UITextPosition *)from toPosition:(UITextPosition *)to {
    return (NSInteger)((RNPosition *)to).at - (NSInteger)((RNPosition *)from).at;
}
- (id<UITextInputTokenizer>)tokenizer {
    static UITextInputStringTokenizer *made;
    if (!made) made = [[UITextInputStringTokenizer alloc] initWithTextInput:self];
    return made;
}
- (UITextPosition *)positionWithinRange:(UITextRange *)range farthestInDirection:(UITextLayoutDirection)direction {
    bool back = direction == UITextLayoutDirectionLeft || direction == UITextLayoutDirectionUp;
    return back ? range.start : range.end;
}
- (UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position inDirection:(UITextLayoutDirection)direction {
    bool back = direction == UITextLayoutDirectionLeft || direction == UITextLayoutDirectionUp;
    return [self textRangeFromPosition:back ? self.beginningOfDocument : position
                            toPosition:back ? position : self.endOfDocument];
}
- (NSWritingDirection)baseWritingDirectionForPosition:(UITextPosition *)position inDirection:(UITextStorageDirection)direction {
    (void)position, (void)direction;
    return NSWritingDirectionLeftToRight;
}
- (void)setBaseWritingDirection:(NSWritingDirection)direction forRange:(UITextRange *)range { (void)direction, (void)range; }
// The app draws the text, and says only where the caret is.
- (CGRect)firstRectForRange:(UITextRange *)range {
    (void)range;
    return g_input_caret;
}
- (CGRect)caretRectForPosition:(UITextPosition *)position {
    (void)position;
    return g_input_caret;
}
- (NSArray<UITextSelectionRect *> *)selectionRectsForRange:(UITextRange *)range {
    (void)range;
    return @[];
}
- (UITextPosition *)closestPositionToPoint:(CGPoint)point {
    (void)point;
    return [RNPosition at:NSMaxRange(g_input_selection)];
}
- (UITextPosition *)closestPositionToPoint:(CGPoint)point withinRange:(UITextRange *)range {
    (void)range;
    return [self closestPositionToPoint:point];
}
- (UITextRange *)characterRangeAtPoint:(CGPoint)point {
    (void)point;
    return nil;
}
@end

// ---- The functions of rift_native.h ----

bool rn_open(const char *title, double width, double height, int64_t flags) {
    @autoreleasepool {
        (void)title; // the name of the app is in its bundle, and its size is that of the screen
        if (!on_main_thread()) return false;
        if (g_window) return fail(@"the window is open already");
        if (!(width >= 1 && width <= 16384 && height >= 1 && height <= 16384))
            return fail(@"the size of a window is 1 to 16384 points");
        if (flags & ~(int64_t)RN_FULL_SIZE_CONTENT) return fail(@"unknown window flag");
        if (!start_metal() || !start_loop_stack()) return false;
        g_events = [NSMutableArray new];
        reset_samples();
    }
    // No pool is open here, as in rn_frame.
    g_in_loop = true;
    rn_switch(&g_app_sp, g_loop_sp);
    @autoreleasepool {
        g_link = [CADisplayLink displayLinkWithTarget:g_view selector:@selector(tick:)];
        g_link.preferredFrameRateRange = CAFrameRateRangeMake(60, 120, 120);
        [g_link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
        return true;
    }
}

// The system ends an app, and the app does not close its window. After an error, the process ends
// when the program returns.
void rn_close(void) {
    @autoreleasepool {
        [g_link invalidate];
        g_link = nil;
    }
}

bool rn_set_menus(const char *text) {
    @autoreleasepool {
        if (!on_main_thread() || !window_is_open()) return false;
        NSError *error = nil;
        NSArray *menus = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:text length:strlen(text)]
                                                         options:0
                                                           error:&error];
        if (![menus isKindOfClass:NSArray.class]) return fail(@"the menus are not a JSON list");
        NSMutableArray<UIKeyCommand *> *commands = [NSMutableArray new];
        for (NSDictionary *menu in menus)
            for (NSDictionary *item in menu[@"items"]) {
                if (![item[@"shortcut"] length]) continue;
                UIKeyCommand *made = key_command(item);
                if (!made) return fail([@"unknown shortcut " stringByAppendingString:item[@"shortcut"]]);
                [commands addObject:made];
            }
        g_commands = commands;
        return true;
    }
}

bool rn_text_input(const char *text, int64_t start, int64_t end, double x, double y, double width, double height,
                   int64_t kind) {
    @autoreleasepool {
        if (!on_main_thread() || !window_is_open()) return false;
        NSString *now = @(text) ?: @"";
        NSUInteger from = units_of(now, MIN(start, end));
        NSRange selection = NSMakeRange(from, units_of(now, MAX(start, end)) - from);
        if (kind < RN_KEYS || kind > RN_LINES) return fail(@"unknown kind of text input");
        if (g_input_ends || !g_input_on || g_input_kind != kind) g_other_input = true;
        g_input_ends = false;
        g_input_on = true;
        g_input_kind = kind;
        g_input_field = kind != RN_KEYS;
        g_input_caret = CGRectMake(x, y, width, height);
        g_told_text = now;
        g_told_selection = selection;
        g_changed = false;
        show_input(now, selection);
        return true;
    }
}

bool rn_text_input_end(void) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        g_marked = nil;
        g_input_ends = true;
        return true;
    }
}

const char *rn_clipboard_read(void) {
    static NSData *kept;
    @autoreleasepool {
        if (!on_main_thread()) return NULL;
        NSString *text = g_pasted ?: UIPasteboard.generalPasteboard.string;
        g_pasted = nil;
        if (!text) return NULL;
        NSMutableData *bytes = [[text dataUsingEncoding:NSUTF8StringEncoding allowLossyConversion:YES] mutableCopy];
        [bytes appendBytes:"" length:1];
        kept = bytes;
        return kept.bytes;
    }
}

bool rn_clipboard_write(const char *text) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        UIPasteboard.generalPasteboard.string = @(text) ?: @"";
        return true;
    }
}

bool rn_open_url(const char *url) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        NSURL *address = web_address(url);
        if (!address) return false;
        [UIApplication.sharedApplication openURL:address options:@{} completionHandler:nil];
        return true;
    }
}

// iOS has no pointer shapes for a touch, and no window that the user moves.
bool rn_cursor(int64_t shape) { return (shape >= RN_ARROW && shape <= RN_RESIZE_Y) || fail(@"unknown pointer shape"); }
bool rn_drag_window(void) { return true; }

// ---- The fonts of the system ----

static NSData *g_fonts[3];
static NSUInteger g_font_length;

static void put_u16(NSMutableData *out, uint16_t n) {
    n = CFSwapInt16HostToBig(n);
    [out appendBytes:&n length:2];
}
static void put_u32(NSMutableData *out, uint32_t n) {
    n = CFSwapInt32HostToBig(n);
    [out appendBytes:&n length:4];
}

// Makes a font file of the tables of the font, because an app cannot rely on a path of the system.
static NSData *font_file(CTFontRef font) {
    NSArray *tags = CFBridgingRelease(CTFontCopyAvailableTables(font, kCTFontTableOptionNoOptions));
    NSUInteger count = tags.count;
    NSMutableData *head = [NSMutableData new], *body = [NSMutableData new];
    uint16_t power = 0;
    while ((2u << power) <= count) power++;
    put_u32(head, 0x00010000);
    put_u16(head, (uint16_t)count);
    put_u16(head, (uint16_t)(16u << power));
    put_u16(head, power);
    put_u16(head, (uint16_t)(count * 16 - (16u << power)));
    for (NSUInteger i = 0; i < count; i++) {
        CTFontTableTag tag = (CTFontTableTag)(uintptr_t)CFArrayGetValueAtIndex((__bridge CFArrayRef)tags, (CFIndex)i);
        NSData *table = CFBridgingRelease(CTFontCopyTable(font, tag, kCTFontTableOptionNoOptions));
        put_u32(head, tag);
        put_u32(head, 0); // the checksum, which no reader here uses
        put_u32(head, (uint32_t)(12 + count * 16 + body.length));
        put_u32(head, (uint32_t)table.length);
        [body appendData:table];
        body.length = (body.length + 3) / 4 * 4;
    }
    [head appendData:body];
    return head;
}

static CTFontRef styled_font(int64_t style) CF_RETURNS_RETAINED {
    if (style == 2) return CFBridgingRetain([UIFont monospacedSystemFontOfSize:14 weight:UIFontWeightRegular]);
    CTFontRef upright = CTFontCreateUIFontForLanguage(kCTFontUIFontSystem, 14, NULL);
    if (style == 0) return upright;
    CTFontRef italic = CTFontCreateCopyWithSymbolicTraits(upright, 14, NULL, kCTFontTraitItalic, kCTFontTraitItalic);
    CFRelease(upright);
    return italic;
}

uint64_t rn_system_font(int64_t style) {
    @autoreleasepool {
        g_font_length = 0;
        if (style < 0 || style > 2) return 0;
        if (!g_fonts[style]) {
            CTFontRef font = styled_font(style);
            if (!font) return 0;
            g_fonts[style] = font_file(font);
            CFRelease(font);
        }
        g_font_length = g_fonts[style].length;
        return (uint64_t)g_fonts[style].bytes;
    }
}
int64_t rn_system_font_length(void) { return (int64_t)g_font_length; }
