// The page process behind `browser_engine`: one WebKitGTK view in a
// GtkOffscreenWindow on a private broadway display that no one watches.
// chasm-app talks to it over the socket on fd 3 using the framing in
// `browser_engine/protocol.rs`; everything else it spawns gets no copy of
// that socket. All GTK work happens on this process's main loop.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <glib-unix.h>
#include <gtk/gtk.h>
#include <math.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#include <webkit2/webkit2.h>

enum { FD = 3 };
// Largest viewport and capture, in pixels, matching WebView.m's bound.
enum { MAX_SIDE = 8192, MAX_PIXELS = 16000000 };
// Live frames go out at most this often.
enum { FRAME_MS = 33 };
// A freeze that hasn't finished by then fails, as when a page script spins.
enum { FREEZE_MS = 5000 };

static const char LOADING[] = "Loading…";
static const char NOT_LOCAL[] = "Only local web pages can open here.";

static GtkWidget *window;
static WebKitWebView *web;
static GPid broadway;
static GByteArray *inbox;
static gboolean visible, focused, dirty, awaiting_ack, blocked, failed;
static guint frame_timer;
static gint64 last_frame;
static guint generation;
static char *pending;
// The last local address the view showed. It stands in for an empty
// document the page sent itself to, which `refused` marks.
static char *last_local;
static gboolean refused;
// The page's size in points, which are its CSS pixels, and in the view's
// pixels, `zoom` times as many. Broadway has no scale factor, so WebKit's
// device scale stays 1 and page zoom gives the page its detail: text,
// shapes and positions draw at the view's pixels, and devicePixelRatio is
// `zoom`. What reads the device scale doesn't see it: srcset and
// image-set pick 1x images, resolution media queries see 1, and a border
// thinner than a CSS pixel rounds up to a whole one.
static struct {
    int width, height;
    int pixel_width, pixel_height;
    double zoom;
} size = {800, 600, 800, 600, 1};
static guint buttons;
// Counts the scales `show` gave the page: the one it has now, the one WebKit
// says it has drawn, and the one the window's surface shows. The surface's
// own size can't tell, as 640x400 points at one pixel each and 320x200 at
// two have the same pixels.
static guint scale_now, scale_rendered, scale_painted;

static void stop_broadway(void);
static void remove_runtime(void);

// Ends this process without returning to GTK, as when chasm-app is gone.
static void quit_now(int code) {
    stop_broadway();
    remove_runtime();
    _exit(code);
}

// --- Writing to chasm-app ---------------------------------------------------

static void put(const void *data, size_t len) {
    const char *p = data;
    while (len) {
        ssize_t n = write(FD, p, len);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            quit_now(0); // chasm-app is gone.
        p += n;
        len -= (size_t)n;
    }
}

static void put_u32(uint32_t v) {
    uint8_t b[4] = {v, v >> 8, v >> 16, v >> 24};
    put(b, 4);
}

static void header(char kind, size_t body) {
    put_u32((uint32_t)body + 1);
    put(&kind, 1);
}

static void send_text(char kind, const char *text) {
    size_t len = text ? strlen(text) : 0;
    header(kind, len);
    put(text, len);
}

static void status(const char *message) {
    uint8_t some = message != NULL;
    size_t len = message ? strlen(message) : 0;
    header('S', 1 + len);
    put(&some, 1);
    put(message, len);
}

static void fatal(const char *message) {
    send_text('X', message);
    quit_now(1);
}

// --- The local page rule, as WebView.m and BrowserUrl state it -------------

static gboolean local(const char *text) {
    if (!text)
        return FALSE;
    g_autoptr(GUri) uri = g_uri_parse(text, G_URI_FLAGS_ENCODED, NULL);
    if (!uri)
        return FALSE;
    const char *scheme = g_uri_get_scheme(uri), *host = g_uri_get_host(uri);
    if (g_ascii_strcasecmp(scheme, "http") && g_ascii_strcasecmp(scheme, "https"))
        return FALSE;
    if (g_uri_get_userinfo(uri) || !host || g_uri_get_port(uri) == 0)
        return FALSE;
    if (!g_ascii_strcasecmp(host, "localhost"))
        return TRUE;
    struct in_addr v4;
    struct in6_addr v6;
    if (inet_pton(AF_INET, host, &v4) == 1)
        return (ntohl(v4.s_addr) >> 24) == 127;
    return inet_pton(AF_INET6, host, &v6) == 1 && IN6_IS_ADDR_LOOPBACK(&v6);
}

static gboolean blank(const char *text) {
    return text && (!strcmp(text, "about:blank") || !strcmp(text, "about:srcdoc"));
}

// --- Pixels ----------------------------------------------------------------

// Copies an image surface as tightly packed premultiplied BGRA, the layout
// of little-endian cairo ARGB32. Returns NULL for anything else or too big.
static uint8_t *bgra(cairo_surface_t *surface, int *w, int *h) {
    if (!surface || cairo_surface_get_type(surface) != CAIRO_SURFACE_TYPE_IMAGE)
        return NULL;
    cairo_surface_flush(surface);
    cairo_format_t format = cairo_image_surface_get_format(surface);
    *w = cairo_image_surface_get_width(surface);
    *h = cairo_image_surface_get_height(surface);
    if ((format != CAIRO_FORMAT_ARGB32 && format != CAIRO_FORMAT_RGB24) || *w <= 0 || *h <= 0 ||
        *w > MAX_SIDE || *h > MAX_SIDE || (gint64)*w * *h > MAX_PIXELS)
        return NULL;
    int stride = cairo_image_surface_get_stride(surface);
    const uint8_t *src = cairo_image_surface_get_data(surface);
    if (!src || stride < *w * 4)
        return NULL;
    uint8_t *out = g_malloc((size_t)*w * *h * 4);
    for (int y = 0; y < *h; y++) {
        uint8_t *row = out + (size_t)y * *w * 4;
        memcpy(row, src + (size_t)y * stride, (size_t)*w * 4);
        if (format == CAIRO_FORMAT_RGB24)
            for (int x = 0; x < *w; x++)
                row[x * 4 + 3] = 0xff;
    }
    return out;
}

static gboolean send_frame(gpointer unused) {
    frame_timer = 0;
    // A page not yet drawn at the scale last shown sends nothing, so
    // chasm-app keeps the frame it has. `drawn` sends the first that is.
    if (!visible || awaiting_ack || !dirty || scale_painted != scale_now)
        return G_SOURCE_REMOVE;
    // A surface GTK hasn't yet given the size last shown would be drawn at
    // the wrong size. The page paints once it has, which sends it.
    cairo_surface_t *surface = gtk_offscreen_window_get_surface(GTK_OFFSCREEN_WINDOW(window));
    if (!surface || cairo_image_surface_get_width(surface) != size.pixel_width ||
        cairo_image_surface_get_height(surface) != size.pixel_height)
        return G_SOURCE_REMOVE;
    int w, h;
    g_autofree uint8_t *pixels = bgra(surface, &w, &h);
    if (!pixels)
        return G_SOURCE_REMOVE;
    dirty = FALSE;
    awaiting_ack = TRUE;
    last_frame = g_get_monotonic_time();
    size_t len = (size_t)w * h * 4;
    header('I', 16 + len);
    put_u32(size.width);
    put_u32(size.height);
    put_u32(w);
    put_u32(h);
    put(pixels, len);
    return G_SOURCE_REMOVE;
}

static void schedule_frame(void) {
    if (!visible || awaiting_ack || !dirty || frame_timer)
        return;
    gint64 wait = FRAME_MS - (g_get_monotonic_time() - last_frame) / 1000;
    frame_timer = g_timeout_add(wait > 0 ? (guint)wait : 0, send_frame, NULL);
}

static gboolean damaged(GtkWidget *widget, GdkEvent *event, gpointer unused) {
    dirty = TRUE;
    schedule_frame();
    return FALSE;
}

// --- Drawing at a new scale -------------------------------------------------

// Whether GTK has laid the page out at the size it was last shown at,
// which it does after the show.
static gboolean laid_out(void) {
    GtkAllocation at;
    gtk_widget_get_allocation(GTK_WIDGET(web), &at);
    return at.width == size.pixel_width && at.height == size.pixel_height;
}

// Settles in the second animation frame from now. WebKit starts one only
// once its compositor has taken the frame before, which has whatever
// reached the page before this script did.
static const char TWO_FRAMES[] =
    "await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))";

static void page_rendered(GObject *source, GAsyncResult *result, gpointer data) {
    g_autoptr(JSCValue) value =
        webkit_web_view_call_async_javascript_function_finish(web, result, NULL);
    // A document that went away answers nothing; the next one is asked as it
    // commits.
    if (!value || GPOINTER_TO_UINT(data) != scale_now)
        return;
    scale_rendered = scale_now;
    // WebKit's frame may still wait for GTK to paint it, or be on the
    // surface already with no paint to come.
    gtk_widget_queue_draw(GTK_WIDGET(web));
}

static void size_arrived(GObject *source, GAsyncResult *result, gpointer data) {
    g_autoptr(JSCValue) value =
        webkit_web_view_call_async_javascript_function_finish(web, result, NULL);
    if (value && GPOINTER_TO_UINT(data) == scale_now)
        webkit_web_view_call_async_javascript_function(web, TWO_FRAMES, -1, NULL, "chasm", NULL,
                                                       NULL, page_rendered, data);
}

// Asks the page to say when it has drawn at the scale last shown, if it
// hasn't, once its size is on the way too. WebKit sends the page a size only
// once it has answered the one before, so an empty script goes first,
// answered after that size. A new size alone waits for nothing, so the page
// keeps up as its pane is dragged.
static void await_drawing(void) {
    if (visible && scale_rendered != scale_now && laid_out())
        webkit_web_view_call_async_javascript_function(web, "", -1, NULL, "chasm", NULL, NULL,
                                                       size_arrived, GUINT_TO_POINTER(scale_now));
}

// GTK painted the page, with WebKit's newest frame.
static gboolean drawn(GtkWidget *widget, cairo_t *cr, gpointer unused) {
    if (scale_painted != scale_now && scale_rendered == scale_now) {
        scale_painted = scale_now;
        dirty = TRUE;
        schedule_frame();
    }
    return FALSE;
}

// --- Freeze ----------------------------------------------------------------

typedef struct {
    uint32_t id;
    guint generation;
    char *script;
    char *before;
    cairo_surface_t *image;
    guint timeout;
    gboolean done;
} Freeze;

static void finish(Freeze *f, cairo_surface_t *image) {
    if (!f->done) {
        int w = 0, h = 0;
        g_autofree uint8_t *pixels = image ? bgra(image, &w, &h) : NULL;
        size_t layout = pixels ? strlen(f->before) : 0, len = pixels ? (size_t)w * h * 4 : 0;
        header('Z', 16 + layout + len);
        put_u32(f->id);
        put_u32(pixels ? w : 0);
        put_u32(pixels ? h : 0);
        put_u32(layout);
        put(f->before, layout);
        put(pixels, len);
    }
    f->done = TRUE;
}

// The freeze still waiting on WebKit, and the one asked for since, which
// starts once WebKit answers it, as when Annotate is cancelled and tried
// again, and once GTK has given the page the size it was last shown at. A
// page whose scripts spin holds the first until it stops spinning, and the
// next times out meanwhile. A newer request replaces a waiting one, which
// fails.
static Freeze *freezing, *queued;

static void start_freeze(Freeze *f);

static void freeze_free(Freeze *f) {
    if (queued == f)
        queued = NULL;
    if (freezing == f) {
        freezing = NULL;
        if (queued) {
            Freeze *next = queued;
            queued = NULL;
            start_freeze(next);
        }
    }
    if (f->timeout)
        g_source_remove(f->timeout);
    if (f->image)
        cairo_surface_destroy(f->image);
    g_free(f->script);
    g_free(f->before);
    g_free(f);
}

static gboolean freeze_timeout(gpointer data) {
    Freeze *f = data;
    f->timeout = 0;
    finish(f, NULL);
    // WebKit holds no callback of a freeze that never started.
    if (f == queued)
        freeze_free(f);
    return G_SOURCE_REMOVE;
}

static char *layout_result(GAsyncResult *result) {
    g_autoptr(GError) error = NULL;
    g_autoptr(JSCValue) value = webkit_web_view_evaluate_javascript_finish(web, result, &error);
    return value && jsc_value_is_string(value) ? jsc_value_to_string(value) : NULL;
}

static gboolean current(Freeze *f) {
    return !f->done && f->generation == generation;
}

static void after_layout(GObject *source, GAsyncResult *result, gpointer data);

static void snapshotted(GObject *source, GAsyncResult *result, gpointer data) {
    Freeze *f = data;
    g_autoptr(GError) error = NULL;
    f->image = webkit_web_view_get_snapshot_finish(web, result, &error);
    if (!f->image || !current(f)) {
        finish(f, NULL);
        return freeze_free(f);
    }
    webkit_web_view_evaluate_javascript(web, f->script, -1, "chasm", NULL, NULL, after_layout, f);
}

static void after_layout(GObject *source, GAsyncResult *result, gpointer data) {
    Freeze *f = data;
    g_autofree char *after = layout_result(result);
    finish(f, current(f) && after && !strcmp(after, f->before) ? f->image : NULL);
    freeze_free(f);
}

static void before_layout(GObject *source, GAsyncResult *result, gpointer data) {
    Freeze *f = data;
    f->before = layout_result(result);
    if (!f->before || !current(f)) {
        finish(f, NULL);
        return freeze_free(f);
    }
    webkit_web_view_get_snapshot(web, WEBKIT_SNAPSHOT_REGION_VISIBLE, WEBKIT_SNAPSHOT_OPTIONS_NONE,
                                 NULL, snapshotted, f);
}

// Whether the page can be captured now.
static gboolean capturable(void) {
    return visible && !webkit_web_view_is_loading(web) && !pending &&
           local(webkit_web_view_get_uri(web));
}

static void start_freeze(Freeze *f) {
    // What changed while it waited fails it, as it would have once started.
    if (f->done || f->generation != generation || !capturable()) {
        finish(f, NULL);
        return freeze_free(f);
    }
    if (!laid_out()) {
        queued = f;
        return;
    }
    freezing = f;
    webkit_web_view_evaluate_javascript(web, f->script, -1, "chasm", NULL, NULL, before_layout, f);
}

static void freeze(uint32_t id, const char *script, size_t len) {
    Freeze *f = g_new0(Freeze, 1);
    f->id = id;
    f->generation = generation;
    if (!capturable()) {
        finish(f, NULL);
        return freeze_free(f);
    }
    f->script = g_strndup(script, len);
    f->timeout = g_timeout_add(FREEZE_MS, freeze_timeout, f);
    if (queued) {
        Freeze *replaced = queued;
        finish(replaced, NULL);
        freeze_free(replaced);
    }
    if (freezing)
        queued = f;
    else
        start_freeze(f);
}

static void allocated(GtkWidget *widget, GdkRectangle *at, gpointer unused) {
    await_drawing();
    if (!freezing && queued && laid_out()) {
        Freeze *next = queued;
        queued = NULL;
        start_freeze(next);
    }
}

// --- Scripts chasm-app runs for an agent ------------------------------------

static void answer(uint32_t id, gboolean ok, const char *text) {
    size_t len = text ? strlen(text) : 0;
    uint8_t flag = ok != FALSE;
    header('E', 5 + len);
    put_u32(id);
    put(&flag, 1);
    put(text, len);
}

static void called(GObject *source, GAsyncResult *result, gpointer data) {
    uint32_t id = GPOINTER_TO_UINT(data);
    g_autoptr(GError) error = NULL;
    g_autoptr(JSCValue) value =
        webkit_web_view_call_async_javascript_function_finish(web, result, &error);
    if (!value)
        return answer(id, FALSE, error ? error->message : "The script failed.");
    if (!jsc_value_is_string(value))
        return answer(id, FALSE, "The script returned no text.");
    g_autofree char *text = jsc_value_to_string(value);
    answer(id, TRUE, text);
}

// Runs `body` as an async function in the page's world, or else in chasm's,
// answering once it settles. A committed local page is required.
static void call(uint32_t id, gboolean page, const char *body, size_t len) {
    if (!local(webkit_web_view_get_uri(web)))
        return answer(id, FALSE, "The browser shows no local page.");
    g_autofree char *script = g_strndup(body, len);
    webkit_web_view_call_async_javascript_function(web, script, -1, NULL, page ? NULL : "chasm",
                                                   NULL, NULL, called, GUINT_TO_POINTER(id));
}

// Runs `script` in the page's world as each of its documents starts, and
// keeps chasm's world for the view's life.
static void add_console(const char *script, size_t len) {
    g_autofree char *source = g_strndup(script, len);
    WebKitUserScript *user =
        webkit_user_script_new(source, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
                               WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
    webkit_user_content_manager_add_script(webkit_web_view_get_user_content_manager(web), user);
    webkit_user_script_unref(user);
    // WebKit forgets a script world nothing holds, and what chasm keeps in
    // its world with it; this script holds it for as long as the view.
    WebKitUserScript *keep = webkit_user_script_new_for_world(
        ";", WEBKIT_USER_CONTENT_INJECT_TOP_FRAME, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
        "chasm", NULL, NULL);
    webkit_user_content_manager_add_script(webkit_web_view_get_user_content_manager(web), keep);
    webkit_user_script_unref(keep);
}

// --- Input -----------------------------------------------------------------

static guint32 now(void) {
    return (guint32)(g_get_monotonic_time() / 1000);
}

static GdkSeat *seat(void) {
    return gdk_display_get_default_seat(gdk_display_get_default());
}

static GdkEvent *event(GdkEventType type, GdkDevice *device) {
    GdkEvent *e = gdk_event_new(type);
    e->any.window = g_object_ref(gtk_widget_get_window(GTK_WIDGET(web)));
    e->any.send_event = TRUE;
    gdk_event_set_device(e, device);
    gdk_event_set_source_device(e, device);
    return e;
}

static void dispatch(GdkEvent *e) {
    gtk_main_do_event(e);
    gdk_event_free(e);
}

static guint button_mask(guint button) {
    return button == 1 ? GDK_BUTTON1_MASK : button == 2 ? GDK_BUTTON2_MASK : GDK_BUTTON3_MASK;
}

// kind: 0 move, 1 press, 2 release, 3 leave. x and y are points.
static void pointer(uint8_t kind, uint8_t button, guint mods, double x, double y) {
    if (button < 1 || button > 3)
        button = 1;
    x *= size.zoom;
    y *= size.zoom;
    GdkDevice *device = gdk_seat_get_pointer(seat());
    if (kind == 3) {
        GdkEvent *e = event(GDK_LEAVE_NOTIFY, device);
        e->crossing.time = now();
        e->crossing.x = e->crossing.x_root = x;
        e->crossing.y = e->crossing.y_root = y;
        e->crossing.mode = GDK_CROSSING_NORMAL;
        e->crossing.detail = GDK_NOTIFY_ANCESTOR;
        e->crossing.state = mods | buttons;
        return dispatch(e);
    }
    if (kind == 0) {
        GdkEvent *e = event(GDK_MOTION_NOTIFY, device);
        e->motion.time = now();
        e->motion.x = e->motion.x_root = x;
        e->motion.y = e->motion.y_root = y;
        e->motion.state = mods | buttons;
        return dispatch(e);
    }
    GdkEvent *e = event(kind == 1 ? GDK_BUTTON_PRESS : GDK_BUTTON_RELEASE, device);
    e->button.time = now();
    e->button.x = e->button.x_root = x;
    e->button.y = e->button.y_root = y;
    e->button.button = button;
    e->button.state = mods | buttons;
    if (kind == 1)
        buttons |= button_mask(button);
    else
        buttons &= ~button_mask(button);
    dispatch(e);
}

// GTK looks up a key's shortcuts through this, and leaves out the modifiers
// it says typing the key used up. Broadway's own never sets those, so GTK
// reads what was on its stack, and Shift, Alt and Control count or not by
// chance. A program's own definition comes before the one GDK gives GTK.
// Here, as on broadway, a key's code is its keysym, which no modifier
// changes, so none is used up.
__attribute__((visibility("default"))) gboolean
gdk_keymap_translate_keyboard_state(GdkKeymap *keymap, guint keycode, GdkModifierType state,
                                    gint group, guint *keyval, gint *effective_group, gint *level,
                                    GdkModifierType *consumed) {
    if (keyval)
        *keyval = keycode;
    if (effective_group)
        *effective_group = 0;
    if (level)
        *level = 0;
    if (consumed)
        *consumed = 0;
    return TRUE;
}

static void key(gboolean pressed, guint keyval, guint mods) {
    GdkEvent *e = event(pressed ? GDK_KEY_PRESS : GDK_KEY_RELEASE, gdk_seat_get_keyboard(seat()));
    // chasm-app names a letter pressed with Control in lower case, but
    // shortcuts with Shift are bound to the capital a keyboard gives. Not U:
    // it has GTK take a character's code until a Shift or Control key is let
    // go, and those never come here, so it would keep every key after it.
    if ((mods & GDK_SHIFT_MASK) && (mods & GDK_CONTROL_MASK) && keyval != GDK_KEY_u)
        keyval = gdk_keyval_to_upper(keyval);
    // Key codes have 16 bits. A character's longer keysym keeps clear of the
    // codes of letters and named keys: cut short, U+FF08 is Backspace.
    e->key.hardware_keycode = keyval > 0xffff ? 0x8000 | (keyval & 0x3fff) : keyval;
    // WebKit types U+007F for Delete when it runs no command, as for Cut with
    // nothing selected. The keypad's Delete does the same and types nothing.
    e->key.keyval = keyval == GDK_KEY_Delete ? GDK_KEY_KP_Delete : keyval;
    e->key.time = now();
    e->key.state = mods;
    dispatch(e);
}

// WebKitGTK scrolls a mouse wheel's smooth delta by this many pixels per
// unit along a view side this long (WebCore's Scrollbar::pixelsPerLineStep).
static double line_step(int side) {
    return (int)pow(side, 2. / 3.);
}

// All are points, as CSS pixels. Smooth scrolling is off, so the page
// moves by exactly dx and dy: WebKit scrolls the view's pixels, which page
// zoom makes `zoom` to a CSS pixel.
static void scroll(guint mods, double x, double y, double dx, double dy) {
    GdkEvent *e = event(GDK_SCROLL, gdk_seat_get_pointer(seat()));
    e->scroll.time = now();
    e->scroll.x = e->scroll.x_root = x * size.zoom;
    e->scroll.y = e->scroll.y_root = y * size.zoom;
    e->scroll.direction = GDK_SCROLL_SMOOTH;
    e->scroll.delta_x = dx * size.zoom / line_step(size.pixel_width);
    e->scroll.delta_y = dy * size.zoom / line_step(size.pixel_height);
    // Shift would swap the axes, which chasm-app has already chosen.
    e->scroll.state = (mods & ~GDK_SHIFT_MASK) | buttons;
    dispatch(e);
}

static void focus(gboolean in) {
    GdkEvent *e = gdk_event_new(GDK_FOCUS_CHANGE);
    e->focus_change.window = g_object_ref(gtk_widget_get_window(window));
    e->focus_change.send_event = TRUE;
    e->focus_change.in = in;
    gdk_event_set_device(e, gdk_seat_get_keyboard(seat()));
    if (in)
        gtk_widget_grab_focus(GTK_WIDGET(web));
    dispatch(e);
}

// --- Visibility and size ---------------------------------------------------

static void release_buttons(void) {
    for (guint b = 1; b <= 3; b++)
        if (buttons & button_mask(b))
            pointer(2, b, 0, -1, -1);
}

// Lays the page out at w by h points, drawn `scale` pixels to the point,
// or as near to that as MAX_SIDE and MAX_PIXELS allow. Showing again at
// the same size and scale changes nothing, so a pane may call it on every
// paint.
static void show(int w, int h, double scale) {
    w = CLAMP(w, 1, MAX_SIDE);
    h = MIN(CLAMP(h, 1, MAX_SIDE), MAX_PIXELS / w);
    // One zoom for both sides keeps the page's shape. A point never gets
    // less than a pixel.
    double zoom = isfinite(scale) && scale > 1 ? scale : 1;
    zoom = fmin(zoom, fmin((double)MAX_SIDE / w, (double)MAX_SIDE / h));
    zoom = fmax(1, fmin(zoom, sqrt((double)MAX_PIXELS / ((double)w * h))));
    int pw = (int)lround(w * zoom), ph = (int)lround(h * zoom);
    if ((gint64)pw * ph > MAX_PIXELS) {
        pw = (int)(w * zoom);
        ph = (int)(h * zoom);
    }
    gboolean changed = FALSE;
    if (w != size.width || h != size.height || zoom != size.zoom) {
        generation++;
        if (zoom != size.zoom)
            scale_now++;
        size.width = w;
        size.height = h;
        size.pixel_width = pw;
        size.pixel_height = ph;
        size.zoom = zoom;
        webkit_web_view_set_zoom_level(web, zoom);
        gtk_widget_set_size_request(GTK_WIDGET(web), pw, ph);
        gtk_window_resize(GTK_WINDOW(window), pw, ph);
        dirty = changed = TRUE;
    }
    if (!visible) {
        visible = TRUE;
        gtk_widget_show(window);
        if (focused)
            focus(TRUE);
        dirty = TRUE;
        changed = TRUE;
    }
    if (changed)
        await_drawing();
    schedule_frame();
}

static void hide(void) {
    focused = FALSE;
    if (!visible)
        return;
    generation++;
    release_buttons();
    focus(FALSE);
    visible = FALSE;
    gtk_widget_hide(window);
    if (frame_timer)
        g_source_remove(frame_timer);
    frame_timer = 0;
    // chasm-app drops an unread frame on hiding, so showing again sends one.
    awaiting_ack = FALSE;
}

// --- Navigation ------------------------------------------------------------

static void load(const char *address, size_t len) {
    if (!len && !pending) {
        if (!local(webkit_web_view_get_uri(web)) && last_local)
            webkit_web_view_load_uri(web, last_local);
        else
            webkit_web_view_reload(web);
        return;
    }
    g_autofree char *url = len ? g_strndup(address, len) : g_strdup(pending);
    if (!local(url))
        return;
    g_free(pending);
    pending = g_strdup(url);
    webkit_web_view_load_uri(web, url);
}

// Goes one page back in the history, or forward, giving up an address
// still on its way.
static void go(gboolean forward) {
    if (forward ? !webkit_web_view_can_go_forward(web) : !webkit_web_view_can_go_back(web))
        return;
    g_clear_pointer(&pending, g_free);
    if (forward)
        webkit_web_view_go_forward(web);
    else
        webkit_web_view_go_back(web);
}

// Says whether the history has a page before this one and after, when
// that changed.
static void history_changed(WebKitBackForwardList *list, WebKitBackForwardListItem *added,
                            gpointer removed, gpointer unused) {
    static int sent = -1;
    uint8_t flags[2] = {webkit_web_view_can_go_back(web), webkit_web_view_can_go_forward(web)};
    if (sent == (flags[0] | flags[1] << 1))
        return;
    sent = flags[0] | flags[1] << 1;
    header('N', 2);
    put(flags, 2);
}

static void send_url(void) {
    const char *uri = webkit_web_view_get_uri(web);
    if (local(uri)) {
        g_free(last_local);
        last_local = g_strdup(uri);
    }
    send_text('U', last_local);
}

static void uri_changed(GObject *object, GParamSpec *spec, gpointer unused) {
    send_url();
}

static void load_changed(WebKitWebView *view, WebKitLoadEvent event, gpointer unused) {
    const char *uri = webkit_web_view_get_uri(web);
    if (event == WEBKIT_LOAD_COMMITTED)
        await_drawing();
    if (event == WEBKIT_LOAD_STARTED) {
        generation++;
        blocked = failed = refused = FALSE;
        status(LOADING);
    } else if (event == WEBKIT_LOAD_COMMITTED && !local(uri)) {
        // Navigation policy lets every frame open an empty document, but
        // this signal is the page's own, which must stay local. WebKitGTK
        // says which frame navigated only now, so the empty page stays
        // until a reload goes back to the last local one.
        refused = TRUE;
        status(NOT_LOCAL);
    } else if (event == WEBKIT_LOAD_FINISHED && !failed && !refused) {
        g_clear_pointer(&pending, g_free);
        status(NULL);
    }
}

static gboolean load_failed(WebKitWebView *view, WebKitLoadEvent event, char *uri, GError *error,
                            gpointer unused) {
    generation++;
    failed = TRUE;
    gboolean ours = error->domain == WEBKIT_POLICY_ERROR ||
                    g_error_matches(error, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED);
    if (!blocked && !ours)
        status("Cannot load this page. Check the server and try again.");
    return TRUE;
}

static void terminated(WebKitWebView *view, WebKitWebProcessTerminationReason reason,
                       gpointer unused) {
    generation++;
    status("Page stopped. Reload to try again.");
}

static gboolean decide(WebKitWebView *view, WebKitPolicyDecision *decision,
                       WebKitPolicyDecisionType type, gpointer unused) {
    if (type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
        // WebKitGTK doesn't say which frame navigates, so every frame may
        // also go to an empty document; load_changed refuses the page's own.
        WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(
            WEBKIT_NAVIGATION_POLICY_DECISION(decision));
        const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
        if (local(uri) || blank(uri)) {
            webkit_policy_decision_use(decision);
        } else {
            webkit_policy_decision_ignore(decision);
            status(NOT_LOCAL);
        }
    } else if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *response = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        gboolean main = webkit_response_policy_decision_is_main_frame_main_resource(response);
        const char *uri =
            webkit_uri_response_get_uri(webkit_response_policy_decision_get_response(response));
        if (webkit_response_policy_decision_is_mime_type_supported(response) &&
            (local(uri) || (!main && blank(uri)))) {
            webkit_policy_decision_use(decision);
        } else {
            webkit_policy_decision_ignore(decision);
            if (main) {
                blocked = TRUE;
                status("Cannot open this response.");
            }
        }
    } else if (type == WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION) {
        // On to "create", which hands the address to chasm-app.
        webkit_policy_decision_use(decision);
    } else {
        webkit_policy_decision_ignore(decision);
    }
    return TRUE;
}

// --- Native UI the page must not reach ---------------------------------------

// No window opens: chasm-app shows the address here or in the system
// browser.
static GtkWidget *no_window(WebKitWebView *view, WebKitNavigationAction *action, gpointer unused) {
    const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
    if (uri && *uri)
        send_text('O', uri);
    return NULL;
}

static gboolean deny_permission(WebKitWebView *view, WebKitPermissionRequest *request,
                                gpointer unused) {
    webkit_permission_request_deny(request);
    return TRUE;
}

static gboolean cancel_authentication(WebKitWebView *view, WebKitAuthenticationRequest *request,
                                      gpointer unused) {
    webkit_authentication_request_cancel(request);
    return TRUE;
}

static gboolean close_option_menu(WebKitWebView *view, WebKitOptionMenu *menu, GdkEvent *event,
                                  GdkRectangle *rect, gpointer unused) {
    webkit_option_menu_close(menu);
    return TRUE;
}

static void cancel_download(WebKitWebContext *context, WebKitDownload *download, gpointer unused) {
    webkit_download_cancel(download);
}

// --- What the page asks chasm-app ------------------------------------------

// The page's dialogs and file requests that wait for chasm-app's answer,
// by the id it was sent with. The page's script waits with them.
static GHashTable *dialogs, *choosers;
static uint32_t last_asked;

// Alerts, confirms and prompts go to chasm-app, which shows them or
// answers for an agent. Leaving a page always goes ahead, as in WebView.m.
static gboolean ask(WebKitWebView *view, WebKitScriptDialog *dialog, gpointer unused) {
    WebKitScriptDialogType type = webkit_script_dialog_get_dialog_type(dialog);
    if (type == WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM) {
        webkit_script_dialog_confirm_set_confirmed(dialog, TRUE);
        return TRUE;
    }
    uint8_t kind = type == WEBKIT_SCRIPT_DIALOG_ALERT     ? 0
                   : type == WEBKIT_SCRIPT_DIALOG_CONFIRM ? 1
                                                          : 2;
    const char *message = webkit_script_dialog_get_message(dialog);
    const char *initial = kind == 2 ? webkit_script_dialog_prompt_get_default_text(dialog) : NULL;
    message = message ? message : "";
    initial = initial ? initial : "";
    uint32_t id = ++last_asked;
    g_hash_table_insert(dialogs, GUINT_TO_POINTER(id), webkit_script_dialog_ref(dialog));
    size_t m = strlen(message), d = strlen(initial);
    header('D', 4 + 1 + 4 + m + d);
    put_u32(id);
    put(&kind, 1);
    put_u32((uint32_t)m);
    put(message, m);
    put(initial, d);
    return TRUE;
}

// Closes dialog `id`: OK with `text` for a prompt, or cancelled.
static void answer_dialog(uint32_t id, gboolean ok, const char *text, size_t len) {
    WebKitScriptDialog *dialog = NULL;
    if (!g_hash_table_steal_extended(dialogs, GUINT_TO_POINTER(id), NULL, (gpointer *)&dialog))
        return;
    switch (webkit_script_dialog_get_dialog_type(dialog)) {
    case WEBKIT_SCRIPT_DIALOG_CONFIRM:
        webkit_script_dialog_confirm_set_confirmed(dialog, ok);
        break;
    case WEBKIT_SCRIPT_DIALOG_PROMPT:
        if (ok) {
            g_autofree char *answer = g_strndup(text, len);
            webkit_script_dialog_prompt_set_text(dialog, answer);
        }
        break;
    default:
        break;
    }
    webkit_script_dialog_close(dialog);
    webkit_script_dialog_unref(dialog);
}

static gboolean choose_files(WebKitWebView *view, WebKitFileChooserRequest *request,
                             gpointer unused) {
    uint32_t id = ++last_asked;
    g_hash_table_insert(choosers, GUINT_TO_POINTER(id), g_object_ref(request));
    uint8_t multiple = webkit_file_chooser_request_get_select_multiple(request);
    header('J', 5);
    put_u32(id);
    put(&multiple, 1);
    return TRUE;
}

// Gives request `id` the NUL-ended paths in `paths`, or cancels it with none.
static void chosen(uint32_t id, const char *paths, size_t len) {
    WebKitFileChooserRequest *request = NULL;
    if (!g_hash_table_steal_extended(choosers, GUINT_TO_POINTER(id), NULL, (gpointer *)&request))
        return;
    g_autoptr(GPtrArray) files = g_ptr_array_new_with_free_func(g_free);
    for (const char *p = paths, *end = paths + len; p < end;) {
        const char *nul = memchr(p, 0, (size_t)(end - p));
        if (!nul)
            break;
        if (nul > p)
            g_ptr_array_add(files, g_strndup(p, (size_t)(nul - p)));
        p = nul + 1;
    }
    gboolean multiple = webkit_file_chooser_request_get_select_multiple(request);
    if (!files->len || (files->len > 1 && !multiple)) {
        webkit_file_chooser_request_cancel(request);
    } else {
        g_ptr_array_add(files, NULL);
        webkit_file_chooser_request_select_files(request, (const char *const *)files->pdata);
    }
    g_object_unref(request);
}

// --- Commands from chasm-app --------------------------------------------------

static uint32_t u32(const uint8_t *p) {
    return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24;
}

static double f64(const uint8_t *p) {
    uint64_t bits = 0;
    for (int i = 7; i >= 0; i--)
        bits = bits << 8 | p[i];
    double v;
    memcpy(&v, &bits, 8);
    return isfinite(v) ? v : 0;
}

static void command(const uint8_t *m, size_t len) {
    if (!len)
        return;
    const uint8_t *a = m + 1;
    size_t n = len - 1;
    switch (m[0]) {
    case 'L':
        return load((const char *)a, n);
    case 'S':
        if (n == 16)
            show((int)MIN(u32(a), MAX_SIDE), (int)MIN(u32(a + 4), MAX_SIDE), f64(a + 8));
        return;
    case 'H':
        return hide();
    case 'F':
        if (n == 1) {
            focused = a[0];
            if (visible)
                focus(focused);
        }
        return;
    case 'P':
        if (n == 22 && visible)
            pointer(a[0], a[1], u32(a + 2), f64(a + 6), f64(a + 14));
        return;
    case 'K':
        if (n == 9 && visible)
            key(a[0], u32(a + 1), u32(a + 5));
        return;
    case 'W':
        if (n == 36 && visible)
            scroll(u32(a), f64(a + 4), f64(a + 12), f64(a + 20), f64(a + 28));
        return;
    case 'A':
        awaiting_ack = FALSE;
        schedule_frame();
        return;
    case 'Z':
        if (n >= 4)
            freeze(u32(a), (const char *)a + 4, n - 4);
        return;
    case 'E':
        if (n >= 5)
            call(u32(a), a[4] != 0, (const char *)a + 5, n - 5);
        return;
    case 'C':
        return add_console((const char *)a, n);
    case 'G':
        if (n == 1)
            go(a[0] != 0);
        return;
    case 'D':
        if (n >= 5)
            answer_dialog(u32(a), a[4] != 0, (const char *)a + 5, n - 5);
        return;
    case 'J':
        if (n >= 4)
            chosen(u32(a), (const char *)a + 4, n - 4);
        return;
    }
}

static gboolean readable(gint fd, GIOCondition condition, gpointer unused) {
    uint8_t buf[65536];
    ssize_t n = read(fd, buf, sizeof buf);
    if (n < 0 && (errno == EINTR || errno == EAGAIN))
        return G_SOURCE_CONTINUE;
    if (n <= 0) {
        gtk_main_quit();
        return G_SOURCE_REMOVE;
    }
    g_byte_array_append(inbox, buf, (guint)n);
    while (inbox->len >= 4) {
        uint32_t len = u32(inbox->data);
        if (len > 64 * 1024 * 1024)
            fatal("command too large");
        if (inbox->len < 4 + len)
            break;
        command(inbox->data + 4, len);
        g_byte_array_remove_range(inbox, 0, 4 + len);
    }
    return G_SOURCE_CONTINUE;
}

static gboolean terminate(gpointer unused) {
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

// --- Startup ---------------------------------------------------------------

static pid_t parent;

static void die_with_parent(gpointer unused) {
    prctl(PR_SET_PDEATHSIG, SIGKILL);
    if (getppid() != parent)
        _exit(1);
}

static char *find_broadwayd(void) {
    return g_file_test(CHASM_BROADWAYD, G_FILE_TEST_IS_EXECUTABLE)
               ? g_strdup(CHASM_BROADWAYD)
               : g_find_program_in_path("broadwayd");
}

// Before 2.52, WebKit's sandboxed web process opens a display of its own,
// and the sandbox keeps it from the private one.
static gboolean webkit_too_old(void) {
    return webkit_get_major_version() * 1000 + webkit_get_minor_version() < 2052;
}

// Starts broadwayd on display :0 of the private XDG_RUNTIME_DIR, its web
// side on a socket file there, and waits until GDK can connect. It is the
// one beside the GTK 3 this was built with, or else the one on PATH.
static void start_broadway(void) {
    const char *dir = g_getenv("XDG_RUNTIME_DIR");
    g_autofree char *program = find_broadwayd();
    if (!program)
        fatal("GTK 3's broadwayd is missing from " CHASM_BROADWAYD
              " and PATH (libgtk-3-bin on Ubuntu)");
    g_autofree char *http = g_build_filename(dir, "http", NULL);
    char *argv[] = {program, "--unixsocket", http, ":0", NULL};
    g_autoptr(GError) error = NULL;
    parent = getpid();
    if (!g_spawn_async(NULL, argv, NULL,
                       G_SPAWN_DO_NOT_REAP_CHILD | G_SPAWN_STDOUT_TO_DEV_NULL |
                           G_SPAWN_STDERR_TO_DEV_NULL,
                       die_with_parent, NULL, &broadway, &error)) {
        g_autofree char *message = g_strdup_printf("cannot start %s: %s", program, error->message);
        fatal(message);
    }
    // GDK's client socket for display :0, in the abstract namespace.
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    int path = snprintf(addr.sun_path + 1, sizeof addr.sun_path - 1, "%s/broadway1.socket", dir);
    if (path <= 0 || (size_t)path >= sizeof addr.sun_path - 1)
        fatal("runtime directory path too long");
    socklen_t size = offsetof(struct sockaddr_un, sun_path) + 1 + path;
    for (int i = 0; i < 500; i++) {
        int s = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        gboolean up = s >= 0 && connect(s, (struct sockaddr *)&addr, size) == 0;
        if (s >= 0)
            close(s);
        if (up)
            return;
        if (waitpid(broadway, NULL, WNOHANG) == broadway) {
            broadway = 0;
            g_autofree char *message = g_strdup_printf("%s exited as it started", program);
            fatal(message);
        }
        g_usleep(10000);
    }
    g_autofree char *message = g_strdup_printf("%s did not start", program);
    fatal(message);
}

static int remove_entry(const char *path, const struct stat *st, int flag, struct FTW *ftw) {
    remove(path);
    return 0;
}

// Removes the private directory chasm-app made for this process, which
// chasm-app also does if this process is killed instead.
static void remove_runtime(void) {
    const char *dir = g_getenv("XDG_RUNTIME_DIR");
    g_autofree char *name = dir ? g_path_get_basename(dir) : NULL;
    if (name && g_str_has_prefix(name, "chasm-webkit-"))
        nftw(dir, remove_entry, 16, FTW_DEPTH | FTW_PHYS);
}

static void stop_broadway(void) {
    if (broadway > 0) {
        kill(broadway, SIGTERM);
        waitpid(broadway, NULL, 0);
        broadway = 0;
    }
}

static WebKitWebView *create_view(void) {
    g_autoptr(WebKitMemoryPressureSettings) memory = webkit_memory_pressure_settings_new();
    webkit_memory_pressure_settings_set_memory_limit(memory, 1024);
    webkit_website_data_manager_set_memory_pressure_settings(memory);
    g_autoptr(WebKitWebsiteDataManager) data = webkit_website_data_manager_new_ephemeral();
    g_autoptr(WebKitWebContext) context = g_object_new(
        WEBKIT_TYPE_WEB_CONTEXT, "website-data-manager", data, "memory-pressure-settings", memory,
        NULL);
    webkit_web_context_set_sandbox_enabled(context, TRUE);
    webkit_web_context_set_cache_model(context, WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER);
    g_signal_connect(context, "download-started", G_CALLBACK(cancel_download), NULL);
    if (!webkit_web_context_get_sandbox_enabled(context) ||
        !webkit_website_data_manager_is_ephemeral(data))
        fatal("cannot isolate the page");

    WebKitSettings *settings = webkit_settings_new_with_settings(
        "enable-developer-extras", FALSE, "javascript-can-open-windows-automatically", FALSE,
        "enable-smooth-scrolling", FALSE, "zoom-text-only", FALSE, "enable-fullscreen", FALSE, "enable-webrtc", FALSE, "enable-media-stream", FALSE,
        "enable-write-console-messages-to-stdout", FALSE, "allow-file-access-from-file-urls", FALSE,
        "allow-universal-access-from-file-urls", FALSE, NULL);
    WebKitWebView *view = g_object_new(WEBKIT_TYPE_WEB_VIEW, "web-context", context, "settings",
                                       settings, "is-ephemeral", TRUE, NULL);
    g_object_unref(settings);

    g_signal_connect(view, "decide-policy", G_CALLBACK(decide), NULL);
    g_signal_connect_after(view, "size-allocate", G_CALLBACK(allocated), NULL);
    g_signal_connect_after(view, "draw", G_CALLBACK(drawn), NULL);
    g_signal_connect(view, "load-changed", G_CALLBACK(load_changed), NULL);
    g_signal_connect(view, "load-failed", G_CALLBACK(load_failed), NULL);
    g_signal_connect(view, "notify::uri", G_CALLBACK(uri_changed), NULL);
    g_signal_connect(view, "web-process-terminated", G_CALLBACK(terminated), NULL);
    g_signal_connect(view, "create", G_CALLBACK(no_window), NULL);
    g_signal_connect(webkit_web_view_get_back_forward_list(view), "changed",
                     G_CALLBACK(history_changed), NULL);
    g_signal_connect(view, "permission-request", G_CALLBACK(deny_permission), NULL);
    g_signal_connect(view, "run-file-chooser", G_CALLBACK(choose_files), NULL);
    g_signal_connect(view, "authenticate", G_CALLBACK(cancel_authentication), NULL);
    g_signal_connect(view, "show-option-menu", G_CALLBACK(close_option_menu), NULL);
    g_signal_connect(view, "script-dialog", G_CALLBACK(ask), NULL);
    const char *quiet[] = {"context-menu", "print", "show-notification", "enter-fullscreen",
                           "run-color-chooser"};
    for (size_t i = 0; i < G_N_ELEMENTS(quiet); i++)
        g_signal_connect(view, quiet[i], G_CALLBACK(gtk_true), NULL);
    return view;
}

// Sends what was written to stderr nowhere from now on. chasm-app reads
// what came before, which is where the dynamic loader's complaints land.
static void quiet_stderr(void) {
    int null = open("/dev/null", O_WRONLY | O_CLOEXEC);
    if (null >= 0) {
        dup2(null, STDERR_FILENO);
        close(null);
    }
}

int main(int argc, char **argv) {
    // Linking WebKitGTK and GTK is all `--version` needs, which the
    // installer checks along with the build.
    if (argc == 2 && !strcmp(argv[1], "--version")) {
        printf("chasm-webkit %s\n", CHASM_BUILD_ID);
        return 0;
    }
    // Whether a page could show, without starting one.
    if (argc == 2 && !strcmp(argv[1], "--check")) {
        g_autofree char *broadwayd = find_broadwayd();
        return webkit_too_old() || !broadwayd;
    }
    if (fcntl(FD, F_SETFD, FD_CLOEXEC) < 0)
        return 2;
    signal(SIGPIPE, SIG_IGN);
    // A running chasm-app can outlive the installation it started from.
    const char *build = g_getenv("CHASM_WEBKIT_BUILD");
    if (!build || strcmp(build, CHASM_BUILD_ID))
        fatal("the page helper is from another build of chasm; quit and reopen chasm");
    g_unsetenv("CHASM_WEBKIT_BUILD");
    if (webkit_too_old()) {
        g_autofree char *message =
            g_strdup_printf("WebKitGTK %u.%u is too old; the page needs 2.52 or later",
                            webkit_get_major_version(), webkit_get_minor_version());
        fatal(message);
    }
    start_broadway();
    gdk_set_allowed_backends("broadway");
    if (!gtk_init_check(&argc, &argv))
        fatal("cannot open the private display");
    // Broadway reports no resolution, which WebKit reads as a negative zoom.
    g_object_set(gtk_settings_get_default(), "gtk-xft-dpi", 96 * 1024, NULL);
    gdk_screen_set_resolution(gdk_screen_get_default(), 96.0);

    dialogs = g_hash_table_new(NULL, NULL);
    choosers = g_hash_table_new(NULL, NULL);
    web = create_view();
    window = gtk_offscreen_window_new();
    gtk_widget_set_size_request(GTK_WIDGET(web), size.pixel_width, size.pixel_height);
    gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(web));
    gtk_widget_show(GTK_WIDGET(web));
    gtk_widget_realize(window);
    // Showing once lays the view out at its size, so a page that loads
    // before it is ever shown has a viewport.
    gtk_widget_show(window);
    gtk_widget_hide(window);
    g_signal_connect(window, "damage-event", G_CALLBACK(damaged), NULL);

    inbox = g_byte_array_new();
    g_unix_fd_add(FD, G_IO_IN | G_IO_HUP | G_IO_ERR, readable, NULL);
    g_unix_signal_add(SIGTERM, terminate, NULL);
    g_unix_signal_add(SIGINT, terminate, NULL);
    quiet_stderr();
    send_text('R', NULL);
    gtk_main();

    gtk_widget_destroy(window);
    stop_broadway();
    remove_runtime();
    return 0;
}
