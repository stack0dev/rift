// Drawing of films: frames with linear light, glow, motion blur, and path traced solids, and a
// video file with sound. Colours are linear, and can be above 1. Lengths are in units of the
// stage, whose origin is in the middle, with y up. packages/rift-film writes these layouts.
// Call every function on the main thread of the process. rn_error has the reason of a failure.
#pragma once
#include <stdbool.h>
#include <stdint.h>

enum {
    RF_MESH = 0,    // triangles of rn_film_mesh, of which x and y count
    RF_BOX = 1,     // a box with round corners, an outline, or a soft shadow
    RF_PICTURE = 2, // the same box with a picture or a video in it
    RF_WORLD = 3,   // the path traced solids, over the whole frame
    RF_STROKE = 4,  // a line with round ends along the parts of a path
    RF_SPARKS = 5,  // many small lights
    RF_GROUP = 6,   // the layers after it as one picture, then those of its mask
};

// The whole frame.
typedef struct {
    float size[2];      // in pixels
    float samples;      // of the solids, for each pixel in each step
    float bounces;      // the most times that light changes direction between the solids
    float back_top[4];  // r, g, b of the backdrop at the top
    float back_low[4];  // and at the bottom
    float glow;         // how much of the light spreads
    float glow_from;    // the brightness from which it does
    float vignette;     // how much darker the corners are
    float grain;        // the strength of the noise of the film
    float split;        // how far red and blue are apart in the corners, in pixels
    float exposure;
    float seed;         // the number of the frame
    float smooth;       // 1 removes the noise of the path tracer
} RFLook;

// One step of a frame. A frame is the mean of its steps, which gives motion blur.
typedef struct {
    float stage[16];    // four rows, from the stage to clip space
    float eye[4];       // of the camera in the world, and the radius of its lens
    float right[4];     // and the distance that is sharp
    float up[4];        // and the tangent of half the angle of the view, from bottom to top
    float forward[4];   // and 1 when the sky shows behind the solids
    float sky[4];       // the light from above, r, g, b
    float horizon[4];
    float ground[4];
} RFStep;

typedef struct {
    float place[3][4];  // three rows, from the mesh to the stage
    float color[4];     // r, g, b, a
    float color_to[4];
    float axis[4];      // x, y, and a direction: color changes to color_to from there along it. For
                        // sparks it changes over their life
    float clip[4];      // left, bottom, right, top, on the stage
    float box[4];       // half the width, half the height, the radius of the corners, the blur. For
                        // a stroke: the part of the path from which and to which it goes, and the
                        // lengths of a dash and a gap as parts of the path. For a group: the four
                        // numbers of its warp
    float mesh;         // or the picture, or the number of layers in a group with those inside them
    float kind;
    float line;         // the width of an outline or a stroke, or 0 for a filled box. For sparks:
                        // their number. For a group: 0 without a mask, or the number of layers in the
                        // mask and 1, which is negative when the group shows outside the mask
    float time;         // in seconds, of a video or of sparks. For a group: its RF_WARP
    float view[4];      // for a picture, which always fills its box: the place in it that stays in
                        // view, 0 to 1 from the left and from the top, and the zoom. For a group:
                        // its blur
    float grade[4];     // of a picture: the saturation, the contrast, the brightness, and the warmth
} RFFlat;

enum {
    RF_STILL = 0,
    RF_RIPPLE = 1, // how far, the length of a wave, the time, and how much further for each unit down
    RF_ARCH = 2,   // how high, and half the width
    RF_TEAR = 3,   // how far, the height of a strip, and a number for chance
};

// The shape of sparks. Angles are in radians, and lengths in units of the layer.
typedef struct {
    float area[2];      // half the width and half the height of where they start
    float angle, turn;  // the direction, and how far they spread around it
    float speed, slowest;
    float pull[2];      // how the speed changes in a second
    float drag, wander;
    float life, shortest;
    float during, again; // the seconds in which they start, and 1 when they do so again
    float size, streak;
    float seed, unused;
} RFSparks;

enum {
    RF_PLAIN = 0,
    RF_WOOD = 1,     // rings around `along`, which are `size` wide
    RF_MARBLE = 2,   // veins, `size` apart
    RF_BRUSHED = 3,  // lines along `along`, `size` wide
    RF_SPUN = 4,     // lines around `along`, `size` wide
    RF_PRINT = 5,    // a picture from -1 to 1 across, seen from the front. What is light in it is up to `size` higher
    RF_MAPS = 6,     // the pictures of a model, by the places in them that its shape has
};

typedef struct {
    float place[3][4];  // three rows, from the mesh to the world
    float color[4];     // r, g, b, and how rough it is, 0 to 1
    float light[4];     // the light that it gives, r, g, b, and how much it is a metal
    float clear;        // how much light goes through it, 0 to 1
    float index;        // of refraction
    float spread;       // how much the index differs between red and blue
    float mesh;
    float deep[4];      // how far red, green, and blue light goes inside it, 0 for a surface, and how rough what is under a worn surface is
    // The finish. Its lengths are those of the mesh.
    float second[4];    // the other colour of the pattern, r, g, b, and an RF_ pattern. For RF_PRINT: the picture, 0, 0, and
                        // the pattern. For RF_MAPS: the pictures of the colour, of how rough (green) and how much a metal
                        // (blue) it is, and of its normals, 0 for none
    float along[4];     // the direction of the pattern, x, y, z, and its size. For RF_MAPS: the picture of its light, or 0; what
                        // its alpha does: 0 nothing, above 0 the least alpha that shows, below 0 the part of the light that it
                        // stops; and how strong the normals are
    float under[4];     // the colour where the surface is worn off, r, g, b, and how much that is a metal
    float marks[4];     // how much is worn, how much is smudged, 0 to 1, the size of both, and a number that moves them all
} RFSolid;

// A lamp: a rectangle that gives light on the side of cross(u, v).
typedef struct {
    float center[4];
    float u[4];         // from the center to the middle of an edge
    float v[4];
    float color[4];     // r, g, b, and 1 when the camera sees it
} RFLamp;

// Smoke, dust, or fog in a box or a ball with a half side or a radius of 1.
typedef struct {
    float place[3][4];  // three rows, from the box or the ball to the world
    float color[4];     // r, g, b, and how many times light meets it in a length of 1 where it is densest
    float light[4];     // the light that it gives, r, g, b, and how much light goes on ahead, -1 to 1
    float drift[4];     // how far its swirls have moved against the wind, and how far they have changed
    float round;        // 1 for a ball
    float swirl;        // the size of the largest swirls, or 0 for none
    float gaps;         // how much is clear between the swirls, 0 to 1
    float soft;         // the part from its sides to its middle over which it gets denser, 0 to 1
} RFSmoke;

// Keeps a shape of rows of 6 floats. A mesh has three rows for a triangle: x, y, z and the normal of
// each corner. A stroke has one for each straight part: x, y, and the part of the path at its start,
// then at its end. Sparks are one RFSparks. 0 is an error.
int64_t rn_film_mesh(const uint8_t *points, int64_t length);
// Keeps a shape of hairs for solids: smooth curves with `each` rows of 4 floats, x, y, z and the radius.
// A hair goes from its second row to the one before its last. 0 is an error.
int64_t rn_film_hairs(const uint8_t *points, int64_t length, int64_t each);
// Keeps the triangles of a model. The rows of all `corners` as for rn_film_mesh, then for each part in
// `parts` (the bits of RF_PART_): for each corner a place in the pictures and a colour, u, v, r, g, b, a;
// for each corner the numbers of 4 bones, then how much each one moves it; and `forms` times a row for
// each corner, how far its place and its normal move in a form. 0 is an error.
enum { RF_PART_MAPS = 1, RF_PART_BONES = 2 };
int64_t rn_film_model(const uint8_t *points, int64_t length, int64_t corners, int64_t parts, int64_t forms);
// A model in a pose: three rows of 4 floats for each bone, then how much of each form it has. 0 is an error.
int64_t rn_film_pose(int64_t model, const uint8_t *numbers, int64_t length);
// Lets go of all shapes, but not between rn_film_begin and rn_film_end.
void rn_film_forget(void);
// Opens a picture or a video, turned as its camera noted it. rn_film_media_width and rn_film_media_height give the size of the
// last one, and rn_film_media_seconds its length, 0 for a picture.
int64_t rn_film_media(const char *path);
// Opens a picture that is a part of a file, for RF_MAPS. With `plain` its numbers are no colours. A length
// of 0 is the rest of the file.
int64_t rn_film_media_part(const char *path, int64_t from, int64_t length, bool plain);
double rn_film_media_width(void);
double rn_film_media_height(void);
double rn_film_media_seconds(void);
double rn_film_media_rate(void); // the frames in a second of the last one, 0 for a picture
// Measures how the camera moves in a video between two times in seconds. It gives the number of
// frames, or -1 for an error. rn_film_movement_bytes has three 32-bit floats for each frame: its
// time, and how far what it shows has moved to the right and down since the frame before, as parts
// of the width and the height.
int64_t rn_film_movement(const char *path, double from, double to);
uint64_t rn_film_movement_bytes(void);
// Opens a video to read its frames in grey, from a time to another and up to a tenth of a second around them, no larger than
// `long_side`. The answer is a number for the reader, or 0 for an error. Two tasks can read with a reader each.
// rn_film_grey_next reads the next frame: 1 when there is one, 0 at the end, and -1 for an error. Then rn_film_grey_bytes has a
// byte for each pixel, row after row from the top, upright as the video shows. The bytes stay until the next call of
// rn_film_grey_next or rn_film_grey_close with this reader. Close each reader once, and do not use it after that.
uint64_t rn_film_grey(const char *path, double from, double to, int64_t long_side);
int64_t rn_film_grey_next(uint64_t reader);
double rn_film_grey_time(uint64_t reader);
int64_t rn_film_grey_width(uint64_t reader);
int64_t rn_film_grey_height(uint64_t reader);
uint64_t rn_film_grey_bytes(uint64_t reader);
void rn_film_grey_close(uint64_t reader);

// A frame is rn_film_begin, rn_film_step for each step, and rn_film_end.
bool rn_film_begin(const uint8_t *look, int64_t length);
// A step is an RFStep, then its layers, its solids, its lamps, and its smoke.
bool rn_film_step(const uint8_t *step, int64_t length, int64_t flats, int64_t solids, int64_t lamps, int64_t smokes);
bool rn_film_end(void);
// Keeps the frame in place of drawing it, so that a program can find out first whether it drew the
// same frames before.
bool rn_film_hold(void);
// The address of 32 bytes that belong to what the held frames show, and to how a video of `rate`
// frames a second has them. They change with the content of a picture, a video, or a shape, and
// with this library, but not with the numbers and the paths that a program uses for them.
uint64_t rn_film_held(int64_t rate);
bool rn_film_draw_held(int64_t number);
void rn_film_drop(void);
// Shows the frame in the RN_PICTURE quads of rn_submit.
bool rn_film_show(void);
// Reads the frame, so that rn_pixels and rn_write_png give it.
bool rn_film_read(void);
// As rn_film_read, for one picture with many frames in columns and rows. The frame `number` 0
// starts a new picture.
bool rn_film_tile(int64_t number, int64_t columns, int64_t rows);

// Reads a sound file as 32-bit floats, two channels, 48000 a second.
bool rn_film_sound(const char *path);
uint64_t rn_film_sound_bytes(void);
int64_t rn_film_sound_length(void);
// Plays a sound in the form of rn_film_sound from a time in seconds. rn_film_played gives the time
// that the user hears, or a negative number when nothing plays.
bool rn_film_play(const uint8_t *sound, int64_t length, double from);
double rn_film_played(void);
void rn_film_stop(void);

// Sets the bits in a second of the picture of the next videos. 0 is for the best picture.
void rn_film_bits(int64_t bits);
// Writes a video. The sound is in the form of rn_film_sound, and can be empty. The file is at the
// path only after rn_film_close.
bool rn_film_open(const char *path, int64_t width, int64_t height, int64_t rate, const uint8_t *sound, int64_t length);
bool rn_film_add(void); // the last frame
// Writes a video from the pictures of other videos, without a new encoding. They must come from
// rn_film_open with one size, rate, and number of bits. `first` is one of them. Call
// rn_film_add_piece for each one, then rn_film_close.
bool rn_film_open_joined(const char *path, const char *first, int64_t rate, const uint8_t *sound, int64_t length);
bool rn_film_add_piece(const char *piece);
// The number of frames in the last video.
int64_t rn_film_count(void);
bool rn_film_close(void);
void rn_film_cancel(void);
