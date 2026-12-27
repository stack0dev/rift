// The movement of the camera in a video. A part of rift_film_macos.h.
//
// Each frame is a small grey picture, with two smaller ones of it. A grid of squares is looked for in
// the next frame, by the method of Lucas and Kanade, from the smallest picture to the largest. The
// middle one of the movements of all squares is that of the camera, also when a person walks through
// a part of the picture.
#pragma once

enum { MOVE_LEVELS = 3, MOVE_HALF = 12, MOVE_LONG = 640 };

typedef struct {
    int wide, high;
    float *level[MOVE_LEVELS]; // each one has half the width of the one before
} MovePicture;

static NSMutableData *g_film_movement;

static void free_move(MovePicture *p) {
    for (int l = 0; l < MOVE_LEVELS; l++) free(p->level[l]);
    memset(p, 0, sizeof *p);
}

// Reads the brightness of a frame, no larger than MOVE_LONG.
static bool read_move(CVPixelBufferRef pixels, MovePicture *p) {
    memset(p, 0, sizeof *p);
    CVPixelBufferLockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
    const uint8_t *from = CVPixelBufferGetBaseAddressOfPlane(pixels, 0);
    size_t row = CVPixelBufferGetBytesPerRowOfPlane(pixels, 0);
    int wide = (int)CVPixelBufferGetWidthOfPlane(pixels, 0), high = (int)CVPixelBufferGetHeightOfPlane(pixels, 0);
    int by = (MAX(wide, high) + MOVE_LONG - 1) / MOVE_LONG;
    p->wide = wide / by;
    p->high = high / by;
    bool ok = from != NULL;
    for (int l = 0; ok && l < MOVE_LEVELS; l++) {
        p->level[l] = malloc(sizeof(float) * (size_t)MAX(p->wide >> l, 1) * (size_t)MAX(p->high >> l, 1));
        ok = p->level[l] != NULL;
    }
    for (int y = 0; ok && y < p->high; y++)
        for (int x = 0; x < p->wide; x++) {
            int sum = 0;
            for (int j = 0; j < by; j++)
                for (int i = 0; i < by; i++) sum += from[(size_t)(y * by + j) * row + (size_t)(x * by + i)];
            p->level[0][y * p->wide + x] = (float)sum / (float)(by * by);
        }
    CVPixelBufferUnlockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
    for (int l = 1; ok && l < MOVE_LEVELS; l++) {
        int w = p->wide >> l, h = p->high >> l, large = p->wide >> (l - 1);
        for (int y = 0; y < h; y++)
            for (int x = 0; x < w; x++) {
                const float *q = p->level[l - 1] + y * 2 * large + x * 2;
                p->level[l][y * w + x] = (q[0] + q[1] + q[large] + q[large + 1]) / 4;
            }
    }
    if (!ok) free_move(p);
    return ok;
}

static float move_at(const float *p, int wide, float x, float y) {
    int i = (int)x, j = (int)y;
    float u = x - (float)i, v = y - (float)j;
    const float *q = p + j * wide + i;
    return (q[0] * (1 - u) + q[1] * u) * (1 - v) + (q[wide] * (1 - u) + q[wide + 1] * u) * v;
}

// Finds the square of `a` around x, y in `b`. It fails when the square has too little to see, or is
// not found.
static bool find_move(const MovePicture *a, const MovePicture *b, float x, float y, float *dx, float *dy) {
    float mx = 0, my = 0;
    for (int l = MOVE_LEVELS - 1; l >= 0; l--) {
        int w = a->wide >> l, h = a->high >> l;
        float cx = x / (float)(1 << l), cy = y / (float)(1 << l);
        const float *p = a->level[l], *q = b->level[l];
        const float edge = MOVE_HALF + 1;
        if (cx < edge || cy < edge || cx >= (float)w - edge - 1 || cy >= (float)h - edge - 1) {
            mx *= 2;
            my *= 2;
            if (l == 0) return false;
            continue;
        }
        double xx = 0, xy = 0, yy = 0;
        for (int j = -MOVE_HALF; j <= MOVE_HALF; j++)
            for (int i = -MOVE_HALF; i <= MOVE_HALF; i++) {
                float gx = (move_at(p, w, cx + (float)i + 1, cy + (float)j) - move_at(p, w, cx + (float)i - 1, cy + (float)j)) / 2;
                float gy = (move_at(p, w, cx + (float)i, cy + (float)j + 1) - move_at(p, w, cx + (float)i, cy + (float)j - 1)) / 2;
                xx += gx * gx;
                xy += gx * gy;
                yy += gy * gy;
            }
        // The direction in which the square has the least to see.
        double least = (xx + yy - sqrt((xx - yy) * (xx - yy) + 4 * xy * xy)) / 2, all = xx * yy - xy * xy;
        double count = (2 * MOVE_HALF + 1) * (2 * MOVE_HALF + 1);
        if (least < 2 * count) {
            if (l == 0) return false;
        } else {
            for (int turn = 0; turn < 12; turn++) {
                float tx = cx + mx, ty = cy + my;
                if (!(tx >= edge && ty >= edge && tx < (float)w - edge - 1 && ty < (float)h - edge - 1)) return false;
                double sx = 0, sy = 0, off = 0;
                for (int j = -MOVE_HALF; j <= MOVE_HALF; j++)
                    for (int i = -MOVE_HALF; i <= MOVE_HALF; i++) {
                        float px = cx + (float)i, py = cy + (float)j;
                        float d = move_at(p, w, px, py) - move_at(q, w, tx + (float)i, ty + (float)j);
                        sx += d * (move_at(p, w, px + 1, py) - move_at(p, w, px - 1, py)) / 2;
                        sy += d * (move_at(p, w, px, py + 1) - move_at(p, w, px, py - 1)) / 2;
                        off += fabsf(d);
                    }
                float ux = (float)((yy * sx - xy * sy) / all), uy = (float)((xx * sy - xy * sx) / all);
                mx += ux;
                my += uy;
                if (l == 0 && turn == 11 && off / count > 20) return false;
                if (fabsf(ux) + fabsf(uy) < 0.003f) break;
            }
        }
        if (l > 0) {
            mx *= 2;
            my *= 2;
        }
    }
    *dx = mx;
    *dy = my;
    return true;
}

static int by_size(const void *a, const void *b) {
    float x = *(const float *)a, y = *(const float *)b;
    return (x > y) - (x < y);
}

static float middle_of(float *list, int count) {
    qsort(list, (size_t)count, sizeof(float), by_size);
    return count & 1 ? list[count / 2] : (list[count / 2 - 1] + list[count / 2]) / 2;
}

// The movement from a to b in pixels, or none when too few squares are found, such as at a cut.
static void move_between(const MovePicture *a, const MovePicture *b, float *dx, float *dy) {
    enum { ACROSS = 12, DOWN = 12 };
    float found[2][ACROSS * DOWN], *xs = found[0], *ys = found[1];
    bool squares[ACROSS * DOWN], *ok = squares;
    dispatch_apply(ACROSS * DOWN, DISPATCH_APPLY_AUTO, ^(size_t n) {
        float x = ((float)(n % ACROSS) + 0.5f) / ACROSS * (float)a->wide, y = ((float)(n / ACROSS) + 0.5f) / DOWN * (float)a->high;
        ok[n] = find_move(a, b, x, y, xs + n, ys + n);
    });
    int count = 0;
    for (int n = 0; n < ACROSS * DOWN; n++)
        if (ok[n]) {
            xs[count] = xs[n];
            ys[count++] = ys[n];
        }
    *dx = count < 8 ? 0 : middle_of(xs, count);
    *dy = count < 8 ? 0 : middle_of(ys, count);
}

// Starts to read the frames of a video from a time to another, and some before and after them. `turns` is how many quarter
// turns to the right they need.
static AVAssetReader *read_frames(const char *path, double from, double to, AVAssetReaderTrackOutput **output, uint32_t *turns) {
    AVURLAsset *video = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:@(path)] options:@{AVURLAssetPreferPreciseDurationAndTimingKey : @YES}];
    AVAssetTrack *track = first_track(video, AVMediaTypeVideo);
    NSError *error = nil;
    AVAssetReader *reader = track ? [AVAssetReader assetReaderWithAsset:video error:&error] : nil;
    if (!reader) {
        fail([NSString stringWithFormat:@"%s: %@", path, error ? error.localizedDescription : @"the file has no video"]);
        return nil;
    }
    *output = [AVAssetReaderTrackOutput
        assetReaderTrackOutputWithTrack:track
                         outputSettings:@{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)}];
    (*output).alwaysCopiesSampleData = NO;
    reader.timeRange = CMTimeRangeMake(CMTimeMakeWithSeconds(MAX(from - 0.1, 0), 90000), CMTimeMakeWithSeconds(MAX(to - from, 0) + 0.2, 90000));
    [reader addOutput:*output];
    if (![reader startReading]) {
        fail(reader.error.localizedDescription);
        return nil;
    }
    *turns = turns_of(video);
    return reader;
}

int64_t rn_film_movement(const char *path, double from, double to) {
    @autoreleasepool {
        AVAssetReaderTrackOutput *output;
        uint32_t turns;
        AVAssetReader *reader = read_frames(path, from, to, &output, &turns);
        if (!reader) return -1;
        g_film_movement = [NSMutableData data];
        MovePicture last = {0};
        int64_t count = 0;
        bool ok = true;
        while (ok) {
            @autoreleasepool {
                CMSampleBufferRef sample = [output copyNextSampleBuffer];
                if (!sample) break;
                CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(sample);
                MovePicture now;
                if (pixels) {
                    ok = read_move(pixels, &now);
                    if (ok) {
                        float row[3] = {(float)CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample)), 0, 0};
                        if (last.wide == now.wide && last.high == now.high) move_between(&last, &now, row + 1, row + 2);
                        float x = row[1] / (float)now.wide, y = row[2] / (float)now.high;
                        // The camera noted how many quarter turns to the right the picture needs.
                        switch (turns) {
                            case 1: row[1] = -y; row[2] = x; break;
                            case 2: row[1] = -x; row[2] = -y; break;
                            case 3: row[1] = y; row[2] = -x; break;
                            default: row[1] = x; row[2] = y;
                        }
                        [g_film_movement appendBytes:row length:sizeof row];
                        count++;
                        free_move(&last);
                        last = now;
                    }
                }
                CFRelease(sample);
            }
        }
        free_move(&last);
        if (reader.status == AVAssetReaderStatusFailed) return fail(reader.error.localizedDescription) - 1;
        return ok ? count : fail(@"cannot read the frames of the video") - 1;
    }
}

uint64_t rn_film_movement_bytes(void) { return (uint64_t)(uintptr_t)g_film_movement.bytes; }

// --- The frames of a video in grey ---

@interface GreyFrames : NSObject {
@public
    AVAssetReader *reader;
    AVAssetReaderTrackOutput *output;
    uint32_t turns;
    int long_side;
    NSMutableData *pixels;
    int64_t wide, high;
    double time;
}
@end
@implementation GreyFrames
@end

static GreyFrames *grey_of(uint64_t reader) { return (__bridge GreyFrames *)(void *)(uintptr_t)reader; }

uint64_t rn_film_grey(const char *path, double from, double to, int64_t long_side) {
    @autoreleasepool {
        if (long_side < 16 || long_side > 8192) return fail(@"a grey frame is 16 to 8192 pixels long");
        AVAssetReaderTrackOutput *output;
        uint32_t turns;
        AVAssetReader *reader = read_frames(path, from, to, &output, &turns);
        if (!reader) return 0;
        GreyFrames *g = [GreyFrames new];
        g->reader = reader;
        g->output = output;
        g->turns = turns;
        g->long_side = (int)long_side;
        g->pixels = [NSMutableData data];
        return (uint64_t)(uintptr_t)CFBridgingRetain(g);
    }
}

// The brightness of a frame, each pixel the mean of a square of the video, turned upright.
static bool read_grey(CVPixelBufferRef pixels, GreyFrames *g) {
    CVPixelBufferLockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
    const uint8_t *from = CVPixelBufferGetBaseAddressOfPlane(pixels, 0);
    size_t row = CVPixelBufferGetBytesPerRowOfPlane(pixels, 0);
    int wide = (int)CVPixelBufferGetWidthOfPlane(pixels, 0), high = (int)CVPixelBufferGetHeightOfPlane(pixels, 0);
    int by = (MAX(wide, high) + g->long_side - 1) / g->long_side, w = wide / by, h = high / by;
    bool ok = from != NULL && w > 0 && h > 0;
    if (ok) {
        g->wide = g->turns & 1 ? h : w;
        g->high = g->turns & 1 ? w : h;
        g->pixels.length = (NSUInteger)w * (NSUInteger)h;
        uint8_t *to = g->pixels.mutableBytes;
        for (int y = 0; y < h; y++)
            for (int x = 0; x < w; x++) {
                int sum = by * by / 2;
                for (int j = 0; j < by; j++)
                    for (int i = 0; i < by; i++) sum += from[(size_t)(y * by + j) * row + (size_t)(x * by + i)];
                int tx = x, ty = y;
                switch (g->turns) {
                    case 1: tx = h - 1 - y; ty = x; break;
                    case 2: tx = w - 1 - x; ty = h - 1 - y; break;
                    case 3: tx = y; ty = w - 1 - x; break;
                    default: break;
                }
                to[(size_t)ty * (size_t)g->wide + (size_t)tx] = (uint8_t)(sum / (by * by));
            }
    }
    CVPixelBufferUnlockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
    return ok || fail(@"cannot read a frame of the video");
}

int64_t rn_film_grey_next(uint64_t reader) {
    GreyFrames *g = grey_of(reader);
    if (!g) return fail(@"no video is open for its grey frames") - 1;
    while (true) {
        @autoreleasepool {
            CMSampleBufferRef sample = [g->output copyNextSampleBuffer];
            if (!sample) {
                if (g->reader.status == AVAssetReaderStatusFailed) return fail(g->reader.error.localizedDescription) - 1;
                return 0;
            }
            CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(sample);
            bool ok = pixels && read_grey(pixels, g);
            g->time = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample));
            CFRelease(sample);
            if (pixels) return ok ? 1 : -1;
        }
    }
}

double rn_film_grey_time(uint64_t reader) { return reader ? grey_of(reader)->time : 0; }
int64_t rn_film_grey_width(uint64_t reader) { return reader ? grey_of(reader)->wide : 0; }
int64_t rn_film_grey_height(uint64_t reader) { return reader ? grey_of(reader)->high : 0; }
uint64_t rn_film_grey_bytes(uint64_t reader) { return reader ? (uint64_t)(uintptr_t)grey_of(reader)->pixels.bytes : 0; }

void rn_film_grey_close(uint64_t reader) {
    if (!reader) return;
    @autoreleasepool {
        GreyFrames *g = CFBridgingRelease((void *)(uintptr_t)reader);
        [g->reader cancelReading];
    }
}
