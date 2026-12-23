// The platform interface of rift-native. Each platform implements these functions.
// Call every function but rn_wake on the main thread of the process.
//
// Lengths are in points from the top left corner. Colours are sRGB, 0 to 1, with straight
// alpha. A function that returns false stores the reason, which rn_error returns.
#pragma once
#include <stdbool.h>
#include <stdint.h>

enum {
    RN_BOX = 0,     // a rectangle with round corners, a border inside its edge, or a shadow
    RN_GLYPH = 1,   // a part of the glyph atlas, drawn in the fill colour
    RN_LINE = 2,    // a line with round ends
    RN_PICTURE = 3, // a box that shows the picture of the scene; of its fill only the alpha counts
    RN_COLORS = 4,  // as RN_GLYPH, with its own colours: four bytes of the atlas for each pixel
};

// One quad of a frame. packages/rift-native/paint.rift writes this layout.
typedef struct {
    float rect[4];   // x, y, width, height; for a line x0, y0, x1, y1
    float fill[4];   // r, g, b, a
    float border[4]; // r, g, b, a; for a glyph its x, y, width, height in the atlas, in pixels
    float clip[4];   // x, y, width, height
    float radius;    // for a line, half its thickness
    float border_width;
    float blur; // the distance outside the edge over which a shadow fades; 0 draws a sharp edge
    float kind;
} RNQuad;

// A scene of solid meshes: its camera, its light, and the sky behind it. Colours are sRGB
// parts, 0 to 1, and the light is computed with them as they are. packages/rift-native/mesh.rift
// writes this layout.
typedef struct {
    float size[2];     // of the picture, in points
    float horizon;     // the part of the height at which the sky changes to its lower colours
    float unused;
    float camera[16];  // four rows, from the world to clip space; w is the distance along the view
    float eye[4];      // x, y, z of the camera
    float sun[4];      // x, y, z of the direction to the sun, with length 1, and its strength
    float ambient[4];  // the light on a face that points down, what a face that points up gets
                       // more, the strength of the highlight, and the most light on a face
    float fog[4];      // r, g, b, and the most of it
    float fog_at[4];   // the distance at which it starts, and over which it grows
    float sky[4][4];   // r, g, b at the top, above the horizon, below it, and at the bottom
} RNScene;

// One mesh in the scene.
typedef struct {
    float place[3][4]; // three rows, from the mesh to the world
    float color[4];    // r, g, b, and the light that the mesh gives itself
    float mesh;        // from rn_mesh
    float unused[3];
} RNSolid;

enum { RN_FULL_SIZE_CONTENT = 1 }; // the content also fills the title bar
enum { RN_TITLE_BAR = 48 };        // the height of that title bar, with the window buttons in its middle

bool rn_open(const char *title, double width, double height, int64_t flags);
void rn_close(void);

// Handles window events until the next frame is due, then returns JSON:
// The first events hold ["dark",b], and the user can change it later.
//   {"reason":"frame"|"timeout"|"closed","time":s,"width":w,"height":h,"scale":k,
//    "insets":[top,right,bottom,left],"events":[...]}
// The system covers the insets: on iOS the status bar, the round corners, and the keyboard.
// ["modifiers",bits] tells that the user pressed or released Shift, Control, Option, or Command.
// ["background"] tells that the user left the app. On iOS the system can stop it after the next
// rn_frame, so the app saves its state first.
// With animate false, a frame is due only after an event. A timeout_ms of 0 waits without
// a limit. Returns NULL on an error. On macOS, do not call this inside an @autoreleasepool.
const char *rn_frame(bool animate, double timeout_ms);

// Makes a frame due with the event ["wake"], also while the window is hidden. Any thread can
// call it. Calls that come before that frame give one event.
void rn_wake(void);

// Sends typed text to an input method first. `text` is the text of the field, `start` and `end`
// its selection in code points, and the rectangle the caret. Call it after each change of these.
// While it is on, rn_frame gives, with the range of `text` that is replaced or -1, -1:
//   ["text",text,from,to]                                 typed text
//   ["compose",text,selection start,selection end,from,to]  text that is not final yet
//   ["select",from,to]                                     a new selection, from the keyboard of iOS
// and "key_down" only for the keys that the input method does not use.
enum {
    RN_KEYS = 0,   // a place that takes typed text and is not a text field; iOS shows no keyboard for it
    RN_FIELD = 1,  // a text field
    RN_SECRET = 2, // a text field that hides its text: no other program reads the keys on macOS
    RN_LINES = 3,  // a text field for sentences, with more than one line
};
bool rn_text_input(const char *text, int64_t start, int64_t end, double x, double y, double width, double height,
                   int64_t kind);
bool rn_text_input_end(void);

// The text on the clipboard, or NULL when there is none. It stays valid until the next call.
const char *rn_clipboard_read(void);
bool rn_clipboard_write(const char *text);

// Sets the menus between the menu of the app and the Window menu, from JSON:
//   [{"title":s,"items":[{"id":s,"title":s,"shortcut":"Command+Shift+z","enabled":b,"checked":b},{}]}]
// {} is a line. rn_frame gives ["menu",id] when the user picks an item.
bool rn_set_menus(const char *menus);

// The bytes of a font file of the system, or 0 where an app reads that file itself. The style is 0
// for the upright font, 1 for the italic one, and 2 for the monospaced one.
uint64_t rn_system_font(int64_t style);
int64_t rn_system_font_length(void);

// Text in the fonts that the system has for other scripts and for emoji, in one line. The width is
// that of a font size of 1. The weight is 400 to 700.
double rn_text_width(const char *text, int64_t weight);
// Draws the text at `size` pixels and keeps it for rn_atlas_write_text. Returns JSON, in pixels from
// the start of the text on its baseline: {"x":x,"y":y,"width":w,"height":h,"colors":b,"advance":a}
const char *rn_draw_text(const char *text, double size, int64_t weight);
// Copies that text to the atlas. With "colors" it is 4 * width bytes wide, for RN_COLORS.
bool rn_atlas_write_text(int64_t x, int64_t y);

// Opens an http, https or mailto address in the app that the user has for it.
bool rn_open_url(const char *url);

// A secret text of the user in the keychain, such as a password, by the name of the service and of
// the account. rn_secret_read returns NULL when there is none, and then rn_error is empty. The text
// stays valid until the next call.
const char *rn_secret_read(const char *service, const char *account);
bool rn_secret_write(const char *service, const char *account, const char *secret);
// Also returns true when there is none.
bool rn_secret_remove(const char *service, const char *account);

// Moves the window with the pointer. Call it for a press on an empty part of the title bar.
bool rn_drag_window(void);

// Writes a file at an absolute path. The old file stays until the new one is complete.
bool rn_save(const char *path, const char *text);

enum { RN_ARROW = 0, RN_TEXT_CURSOR = 1, RN_HAND = 2, RN_RESIZE_X = 3, RN_RESIZE_Y = 4 };
bool rn_cursor(int64_t shape);

// Draws `count` quads over an opaque clear colour and presents them.
bool rn_submit(const uint8_t *quads, int64_t length, double r, double g, double b);

// Starts an empty glyph atlas of size * size pixels, one byte of coverage each. Frames that
// were submitted before keep the old one.
bool rn_atlas_reset(int64_t size);
// Copies w * h bytes to the atlas. The app writes each part of an atlas once.
bool rn_atlas_write(const uint8_t *alpha, int64_t length, int64_t x, int64_t y, int64_t w, int64_t h);

// Keeps a mesh of triangles on the GPU: nine floats for each, x, y, z of its corners. A
// triangle has one colour, and shows from the side from which its corners go counterclockwise.
// Returns its number, or 0 on an error.
int64_t rn_mesh(const uint8_t *points, int64_t length);
bool rn_mesh_free(int64_t mesh);

// Draws a picture of the solids before the quads of the next rn_submit or rn_render, where
// RN_PICTURE quads show it. Later frames show the same picture until the next rn_scene.
bool rn_scene(const uint8_t *scene, int64_t scene_length, const uint8_t *solids, int64_t length);

// Draws the same quads with no window. rn_pixels then points to width * scale * height *
// scale pixels, four bytes each (r, g, b, a), until the next rn_render.
bool rn_render(const uint8_t *quads, int64_t length, double width, double height, double scale,
               double r, double g, double b);
uint64_t rn_pixels(void);
int64_t rn_pixels_length(void);
bool rn_write_png(const char *path);

// JSON lists in milliseconds, one number per frame since rn_open: "cpu" from the start of a
// frame to its commit without the wait for a drawable, "wait" that wait, "gpu", and
// "interval" between two frames on the display.
const char *rn_stats(void);
const char *rn_error(void);
