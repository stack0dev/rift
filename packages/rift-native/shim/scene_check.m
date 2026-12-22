// Checks meshes and scenes of the macOS shim, with wrong input too. Opens no window.
#import <Foundation/Foundation.h>
#import "rift_native.h"

static int bad;
static void expect(bool ok, const char *what) { printf("%s: %s\n", ok ? "ok" : "FAILED", what); bad |= !ok; }

int main(void) {
    float tri[9] = {-1, -1, 0, 1, -1, 0, 0, 1, 0};
    int64_t a = rn_mesh((uint8_t *)tri, 36), b = rn_mesh((uint8_t *)tri, 36);
    expect(a && b && a != b, "meshes");
    // The camera shows x and y from -1 to 1, and each point is at a depth of 0.5.
    RNScene s = {
        .size = {40, 20},
        .horizon = 0.5,
        .camera = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0.5, 0, 0, 0, 1},
        .eye = {0, 0, 9},
        .sun = {0, 1, 0, 0},
        .ambient = {1, 0, 0, 1},
        .fog_at = {1e6, 1},
    };
    static RNSolid many[5000];
    for (int i = 0; i < 5000; i++)
        many[i] = (RNSolid){.place = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}}, .color = {1, 0, 0, 0}, .mesh = i % 7 ? a : b};
    RNQuad q = {.rect = {0, 0, 40, 20}, .fill = {0, 0, 0, 1}, .clip = {0, 0, 40, 20}, .kind = RN_PICTURE};
    expect(rn_render((uint8_t *)&q, 80, 40, 20, 1, 1, 1, 1) && ((uint8_t *)rn_pixels())[0] == 255, "a picture before the first scene is clear");
    expect(rn_scene((uint8_t *)&s, sizeof s, (uint8_t *)many, sizeof many), "5,000 solids");
    expect(rn_mesh_free(b) && !rn_mesh_free(b) && !rn_mesh_free(99), "a mesh is freed once, also when a scene waits with it");
    expect(rn_render((uint8_t *)&q, 80, 40, 20, 2, 1, 1, 1), "the scene draws");
    const uint8_t *p = (const uint8_t *)rn_pixels() + (20 * 80 + 40) * 4;
    expect(p[0] == 255 && p[1] == 0, "the solid is red");
    expect(!rn_scene((uint8_t *)&s, sizeof s, (uint8_t *)many, sizeof many), "a freed mesh is refused");
    expect(!rn_scene((uint8_t *)&s, 10, NULL, 0) && !rn_scene(NULL, sizeof s, NULL, 0) && !rn_scene((uint8_t *)&s, sizeof s, (uint8_t *)many, 81), "wrong lengths are refused");
    expect(!rn_mesh((uint8_t *)tri, 35) && !rn_mesh(NULL, 36) && !rn_mesh((uint8_t *)tri, 0) && !rn_mesh((uint8_t *)tri, -36), "wrong meshes are refused");
    many[0].mesh = NAN;
    expect(!rn_scene((uint8_t *)&s, sizeof s, (uint8_t *)many, 80), "a mesh number that is no number is refused");
    s.size[0] = NAN;
    expect(!rn_scene((uint8_t *)&s, sizeof s, NULL, 0), "a size that is no number is refused");
    s.size[0] = 1e9;
    expect(rn_scene((uint8_t *)&s, sizeof s, NULL, 0) && !rn_render(NULL, 0, 40, 20, 1, 1, 1, 1), "a size that is too large is refused");
    s.size[0] = 40;
    expect(rn_scene((uint8_t *)&s, sizeof s, NULL, 0) && rn_render((uint8_t *)&q, 80, 40, 20, 1, 1, 1, 1), "a scene with no solids draws after that");
    return bad;
}
