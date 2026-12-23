// The drawing functions of shim/rift_native.h for a web page, on WebGPU.
//
// `createGpu` gives the library `librift_native` for `instantiate` of a module that
// `rift build --wasm --js` made. Its frames go to the canvas that `target` was called with last.
// shim/rift_native_macos.m has the same shaders for Metal.

const QUAD_BYTES = 80; // RNQuad
const SCENE_BYTES = 224; // RNScene
const SOLID_BYTES = 80; // RNSolid
const SOLID_MESH = 64; // the place of the mesh in it
const TRIANGLE_BYTES = 36;
const SAMPLES = 4;

const SHADER = /* wgsl */ `
struct Quad { rect: vec4f, fill: vec4f, border: vec4f, clip: vec4f, radius: f32, border_width: f32, blur: f32, kind: f32 };
struct View { size: vec2f, scale: f32, unused: f32 };
struct Vary { @builtin(position) position: vec4f, @location(0) at: vec2f, @location(1) @interpolate(flat) id: u32 };

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> quads: array<Quad>;
@group(0) @binding(2) var atlas: texture_2d<f32>;
@group(0) @binding(3) var picture: texture_2d<f32>;
@group(0) @binding(4) var smooth_edges: sampler;

const GLYPH = 1.0;
const LINE = 2.0;
const PICTURE = 3.0;
const COLORS = 4.0;

@vertex fn quad_vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) id: u32) -> Vary {
  let q = quads[id];
  var low = q.rect.xy;
  var high = q.rect.xy + q.rect.zw;
  var grow = q.blur + 1 / view.scale;
  if (q.kind == GLYPH || q.kind == COLORS) { grow = 0; }
  if (q.kind == LINE) {
    low = min(q.rect.xy, q.rect.zw);
    high = max(q.rect.xy, q.rect.zw);
    grow += q.radius;
  }
  let at = mix(low - grow, high + grow, vec2f(f32(corner & 1), f32(corner >> 1)));
  let ndc = at / view.size * 2 - 1;
  return Vary(vec4f(ndc.x, -ndc.y, 0, 1), at, id);
}

fn box_distance(p: vec2f, half_size: vec2f, radius: f32) -> f32 {
  let d = abs(p) - half_size + radius;
  return length(max(d, vec2f(0))) + min(max(d.x, d.y), 0) - radius;
}

fn line_distance(p: vec2f, a: vec2f, b: vec2f) -> f32 {
  let ab = b - a;
  let ap = p - a;
  return length(ap - ab * saturate(dot(ap, ab) / max(dot(ab, ab), 1e-6)));
}

@fragment fn quad_fragment(in: Vary) -> @location(0) vec4f {
  let q = quads[in.id];
  let before = (in.at - q.clip.xy) * view.scale + 0.5;
  let after = (q.clip.xy + q.clip.zw - in.at) * view.scale + 0.5;
  let inside = saturate(before) * saturate(after);
  var fill = vec4f(q.fill.rgb * q.fill.a, q.fill.a) * inside.x * inside.y;
  if (q.kind == GLYPH) {
    let pixel = floor((in.at - q.rect.xy) * view.scale);
    let place = q.border.xy + clamp(pixel, vec2f(0), q.border.zw - 1);
    return fill * textureLoad(atlas, vec2u(place), 0).r;
  }
  if (q.kind == COLORS) {
    let last = vec2f(q.border.z / 4, q.border.w) - 1;
    let pixel = clamp(floor((in.at - q.rect.xy) * view.scale), vec2f(0), last);
    let first = vec2u(q.border.xy + vec2f(pixel.x * 4, pixel.y));
    var color: vec4f;
    for (var i = 0u; i < 4; i++) { color[i] = textureLoad(atlas, first + vec2u(i, 0), 0).r; }
    return color * fill.a;
  }
  if (q.kind == LINE) {
    return fill * saturate(0.5 + (q.radius - line_distance(in.at, q.rect.xy, q.rect.zw)) * view.scale);
  }
  if (q.kind == PICTURE) {
    fill = textureSampleLevel(picture, smooth_edges, (in.at - q.rect.xy) / q.rect.zw, 0) * fill.a;
  }
  let half_size = q.rect.zw / 2;
  let radius = min(q.radius, min(half_size.x, half_size.y));
  let d = box_distance(in.at - q.rect.xy - half_size, half_size, radius);
  if (q.blur > 0) {
    let fade = saturate(1 - max(d, 0) / q.blur);
    return fill * fade * fade;
  }
  let half_border = q.border_width / 2;
  var ring = 0.0;
  if (q.border_width > 0) { ring = saturate(0.5 - (abs(d + half_border) - half_border) * view.scale); }
  let top = vec4f(q.border.rgb * q.border.a, q.border.a) * ring * inside.x * inside.y;
  return top + fill * saturate(0.5 - d * view.scale) * (1 - top.a);
}
`;

const SCENE_SHADER = /* wgsl */ `
struct Scene {
  size: vec2f, horizon: f32, unused: f32,
  camera: array<vec4f, 4>, eye: vec4f, sun: vec4f, ambient: vec4f, fog: vec4f, fog_at: vec4f, sky: array<vec4f, 4>,
};
struct Solid { place: array<vec4f, 3>, color: vec4f, mesh: vec4f };
struct SolidVary { @builtin(position) position: vec4f, @location(0) @interpolate(flat) color: vec3f };

@group(0) @binding(0) var<uniform> scene: Scene;
@group(0) @binding(1) var<storage, read> solids: array<Solid>;
@group(1) @binding(0) var<storage, read> points: array<f32>;

// packages/rift-engine/render3d.rift has the same light. It is the light of the whole triangle,
// so each corner reads the other two.
@vertex fn solid_vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) id: u32) -> SolidVary {
  let solid = solids[id];
  var p: array<vec3f, 3>;
  var distance = 0.0;
  for (var i = 0u; i < 3; i++) {
    let at = (corner - corner % 3 + i) * 3;
    let local = vec4f(points[at], points[at + 1], points[at + 2], 1);
    p[i] = vec3f(dot(solid.place[0], local), dot(solid.place[1], local), dot(solid.place[2], local));
    distance += dot(scene.camera[3], vec4f(p[i], 1)) / 3;
  }
  var normal = cross(p[1] - p[0], p[2] - p[0]);
  normal /= max(length(normal), 1e-12);
  let to_eye = normalize(scene.eye.xyz - p[0]);
  let light = scene.ambient.x + scene.ambient.y * (normal.y * 0.5 + 0.5) + solid.color.a +
    scene.sun.w * max(dot(normal, scene.sun.xyz), 0);
  var shine = max(dot(normal, normalize(scene.sun.xyz + to_eye)), 0);
  shine *= shine;
  shine *= shine;
  shine *= shine;
  let color = solid.color.rgb * min(light, scene.ambient.w) + shine * scene.ambient.z;
  let fog = saturate((distance - scene.fog_at.x) / scene.fog_at.y) * scene.fog.a;
  let at = vec4f(p[corner % 3], 1);
  return SolidVary(
    vec4f(dot(scene.camera[0], at), dot(scene.camera[1], at), dot(scene.camera[2], at), dot(scene.camera[3], at)),
    saturate(mix(color, scene.fog.rgb, fog)),
  );
}

@fragment fn solid_fragment(in: SolidVary) -> @location(0) vec4f { return vec4f(in.color, 1); }

struct SkyVary { @builtin(position) position: vec4f, @location(0) @interpolate(flat) height: f32 };

// The number of the instance is the height of the picture in pixels.
@vertex fn sky_vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) height: u32) -> SkyVary {
  return SkyVary(vec4f(select(-1.0, 3.0, corner == 1), select(-1.0, 3.0, corner == 2), 1, 1), f32(height));
}

@fragment fn sky_fragment(in: SkyVary) -> @location(0) vec4f {
  let down = floor(in.position.y) / max(in.height - 1, 1);
  if (down < scene.horizon) {
    return vec4f(mix(scene.sky[0].rgb, scene.sky[1].rgb, down / scene.horizon), 1);
  }
  return vec4f(mix(scene.sky[2].rgb, scene.sky[3].rgb, (down - scene.horizon) / max(1 - scene.horizon, 1e-6)), 1);
}
`;

/** Whether this browser can start WebGPU. A browser gives it only to a page from HTTPS or localhost. */
export function hasWebGpu() {
  return Boolean(globalThis.navigator?.gpu);
}

/**
 * Starts WebGPU. `onRestore` is called when a new device took the place of a lost one: the app
 * must then start a new atlas, if it uses one, and draw again. Meshes and the last scene stay.
 * `onError` gets each error that the device reports.
 */
export async function createGpu({ onRestore, onError = (e) => console.error(e) } = {}) {
  if (!hasWebGpu()) throw new Error("This browser does not have WebGPU.");
  let device, pipeline, format, view, quads, atlas, group, smooth;
  let solidPipeline, skyPipeline, sceneView, solids, sceneGroup;
  let picture, colors, depths; // the last scene, and the samples behind it
  const meshes = new Map(); // number -> { bytes, buffer, group, freed }
  let lastMesh = 0;
  let scene = null; // the last scene: { bytes, solids, runs }
  let sceneWaits = false; // whether a new picture of it is due
  let current = null;
  let last = "";
  let closed = false;
  let hasGlyphs = false; // whether the app started an atlas
  const contexts = new WeakMap();
  const writer = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
  let drawn = null; // the last text of rn_draw_text: { bytes, wide, high }

  function fail(message) {
    last = message;
    return false;
  }

  async function start() {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) throw new Error("This computer has no GPU that WebGPU can use.");
    // The largest atlas has 8192 pixels on a side, which every WebGPU device supports.
    const next = await adapter.requestDevice();
    next.addEventListener("uncapturederror", (e) => onError(e.error));
    next.lost.then(async () => {
      if (closed) return;
      try {
        await start();
        onRestore?.();
      } catch (e) {
        onError(e);
      }
    });
    format = navigator.gpu.getPreferredCanvasFormat();
    const module = next.createShaderModule({ code: SHADER });
    const premultiplied = { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" };
    pipeline = await next.createRenderPipelineAsync({
      layout: "auto",
      vertex: { module, entryPoint: "quad_vertex" },
      fragment: { module, entryPoint: "quad_fragment", targets: [{ format, blend: { color: premultiplied, alpha: premultiplied } }] },
      primitive: { topology: "triangle-strip" },
    });
    const sceneModule = next.createShaderModule({ code: SCENE_SHADER });
    const group0 = next.createBindGroupLayout({
      entries: [
        { binding: 0, visibility: GPUShaderStage.VERTEX | GPUShaderStage.FRAGMENT, buffer: { type: "uniform" } },
        { binding: 1, visibility: GPUShaderStage.VERTEX, buffer: { type: "read-only-storage" } },
      ],
    });
    const group1 = next.createBindGroupLayout({
      entries: [{ binding: 0, visibility: GPUShaderStage.VERTEX, buffer: { type: "read-only-storage" } }],
    });
    const layout = next.createPipelineLayout({ bindGroupLayouts: [group0, group1] });
    const scenePipeline = (what, layout, primitive, depth) =>
      next.createRenderPipelineAsync({
        layout,
        vertex: { module: sceneModule, entryPoint: `${what}_vertex` },
        fragment: { module: sceneModule, entryPoint: `${what}_fragment`, targets: [{ format }] },
        primitive,
        multisample: { count: SAMPLES },
        depthStencil: { format: "depth32float", ...depth },
      });
    [solidPipeline, skyPipeline] = await Promise.all([
      scenePipeline("solid", layout, { cullMode: "back", frontFace: "ccw" }, { depthCompare: "less", depthWriteEnabled: true }),
      scenePipeline("sky", next.createPipelineLayout({ bindGroupLayouts: [group0] }), {}, { depthCompare: "always", depthWriteEnabled: false }),
    ]);
    device = next;
    sceneView = device.createBuffer({ size: SCENE_BYTES, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    smooth = device.createSampler({ magFilter: "linear", minFilter: "linear" });
    solids = sceneGroup = colors = depths = null;
    // One clear pixel before the first scene.
    picture = sceneTexture([1, 1], 1);
    for (const mesh of meshes.values()) mesh.buffer = mesh.group = null;
    if (scene) for (const { mesh } of scene.runs) mesh.buffer = mesh.group = null;
    sceneWaits = scene !== null;
    view = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    quads = null;
    atlas = null;
    group = null;
  }

  function contextOf(canvas) {
    let known = contexts.get(canvas);
    if (!known || known.device !== device) {
      const context = canvas.getContext("webgpu");
      if (!context) return null;
      context.configure({ device, format, alphaMode: "opaque" });
      known = { device, context };
      contexts.set(canvas, known);
    }
    return known.context;
  }

  function sceneTexture(size, sampleCount, textureFormat = format) {
    const use = sampleCount === 1 ? GPUTextureUsage.TEXTURE_BINDING : 0;
    return device.createTexture({ size, sampleCount, format: textureFormat, usage: GPUTextureUsage.RENDER_ATTACHMENT | use });
  }

  /** The bind group of a mesh, which has a buffer from its first use on a device. */
  function meshGroup(mesh) {
    if (!mesh.group) {
      mesh.buffer = device.createBuffer({ size: mesh.bytes.length, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
      device.queue.writeBuffer(mesh.buffer, 0, mesh.bytes);
      mesh.group = device.createBindGroup({
        layout: solidPipeline.getBindGroupLayout(1),
        entries: [{ binding: 0, resource: { buffer: mesh.buffer } }],
      });
    }
    return mesh.group;
  }

  /** Draws the scene to `picture`, if there is a new one. */
  function encodeScene(encoder, scale) {
    if (!sceneWaits) return true;
    const [width, height] = [0, 1].map((i) => Math.max(1, Math.round(scene.bytes[i] * scale)));
    if (Math.max(width, height) > device.limits.maxTextureDimension2D) return fail("the picture of a scene is too large");
    if (!colors || colors.width !== width || colors.height !== height) {
      for (const old of [picture, colors, depths]) old?.destroy();
      picture = sceneTexture([width, height], 1);
      colors = sceneTexture([width, height], SAMPLES);
      depths = sceneTexture([width, height], SAMPLES, "depth32float");
      group = null;
    }
    if (!solids || solids.size < scene.solids.length) {
      solids?.destroy();
      solids = device.createBuffer({
        size: Math.max(1 << 14, 2 ** Math.ceil(Math.log2(scene.solids.length || 1))),
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
      });
      sceneGroup = null;
    }
    device.queue.writeBuffer(sceneView, 0, scene.bytes);
    if (scene.solids.length > 0) device.queue.writeBuffer(solids, 0, scene.solids);
    sceneGroup ??= device.createBindGroup({
      layout: solidPipeline.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: sceneView } },
        { binding: 1, resource: { buffer: solids } },
      ],
    });
    const pass = encoder.beginRenderPass({
      colorAttachments: [{ view: colors.createView(), resolveTarget: picture.createView(), loadOp: "clear", storeOp: "discard" }],
      depthStencilAttachment: { view: depths.createView(), depthLoadOp: "clear", depthClearValue: 1, depthStoreOp: "discard" },
    });
    pass.setBindGroup(0, sceneGroup);
    pass.setPipeline(skyPipeline);
    pass.draw(3, 1, 0, height);
    pass.setPipeline(solidPipeline);
    for (const { mesh, first, count } of scene.runs) {
      pass.setBindGroup(1, meshGroup(mesh));
      pass.draw(mesh.bytes.length / 12, count, 0, first);
    }
    pass.end();
    sceneWaits = false;
    return true;
  }

  /** The commands of a frame, or null when the scene cannot be drawn. */
  function encode(texture, bytes, size, scale, clear) {
    const encoder = device.createCommandEncoder();
    if (!encodeScene(encoder, scale)) return null;
    const count = bytes.length / QUAD_BYTES;
    if (!quads || quads.size < bytes.length) {
      quads?.destroy();
      quads = device.createBuffer({
        size: Math.max(1 << 16, 2 ** Math.ceil(Math.log2(bytes.length || 1))),
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
      });
      group = null;
    }
    // Both calls copy the bytes now.
    if (count > 0) device.queue.writeBuffer(quads, 0, bytes);
    device.queue.writeBuffer(view, 0, new Float32Array([size[0], size[1], scale, 0]));
    group ??= device.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: view } },
        { binding: 1, resource: { buffer: quads } },
        { binding: 2, resource: atlas.createView() },
        { binding: 3, resource: picture.createView() },
        { binding: 4, resource: smooth },
      ],
    });
    const pass = encoder.beginRenderPass({
      colorAttachments: [{ view: texture.createView(), loadOp: "clear", storeOp: "store", clearValue: [...clear, 1] }],
    });
    if (count > 0) {
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      pass.draw(4, count);
    }
    pass.end();
    return encoder;
  }

  function makeAtlas(side) {
    // A frame that was submitted keeps the old texture until the GPU finished it.
    atlas?.destroy();
    atlas = device.createTexture({
      size: [side, side],
      format: "r8unorm",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
    });
    group = null;
  }

  /** Chooses the font of the system for text that the font of the app has no characters for. */
  function systemFont(size, weight) {
    writer.font = `${weight >= 600n ? 600 : 400} ${size}px system-ui, sans-serif`;
  }

  /** One byte for each pixel of a text in one colour, or four when it has colours of its own. */
  function atlasBytes(rgba, colors) {
    const out = new Uint8Array(colors ? rgba.length : rgba.length / 4);
    for (let i = 0; i < rgba.length; i += 4) {
      const alpha = rgba[i + 3];
      if (colors) {
        for (let part = 0; part < 3; part++) out[i + part] = Math.round((rgba[i + part] * alpha) / 255);
        out[i + 3] = alpha;
      } else {
        out[i / 4] = alpha;
      }
    }
    return out;
  }

  const librift_native = {
    rn_submit(bytes, _length, r, g, b) {
      if (!current) return fail("no canvas was chosen");
      if (!atlas) {
        if (hasGlyphs) return fail("the app did not start an atlas");
        makeAtlas(1);
      }
      if (bytes.length % QUAD_BYTES !== 0) return fail("the length of the quads is wrong");
      if (bytes.length > device.limits.maxStorageBufferBindingSize) return fail("a frame has too many quads");
      const { canvas, scale } = current;
      const context = contextOf(canvas);
      if (!context) return fail("the canvas cannot show WebGPU");
      const size = [canvas.width / scale, canvas.height / scale];
      const encoder = encode(context.getCurrentTexture(), bytes, size, scale, [r, g, b]);
      if (!encoder) return false;
      device.queue.submit([encoder.finish()]);
      current.frame = { bytes: bytes.slice(), size, clear: [r, g, b] };
      return true;
    },
    rn_atlas_reset(size) {
      const side = Number(size);
      if (side < 1 || side > device.limits.maxTextureDimension2D) return fail("the size of the atlas is wrong");
      hasGlyphs = true;
      makeAtlas(side);
      return true;
    },
    rn_atlas_write(alpha, _length, x, y, w, h) {
      const [left, top, width, height] = [x, y, w, h].map(Number);
      if (!atlas || left < 0 || top < 0 || width < 1 || height < 1 || left + width > atlas.width || top + height > atlas.height) {
        return fail("the glyph is outside of the atlas");
      }
      if (alpha.length !== width * height) return fail("the length of the glyph is wrong");
      device.queue.writeTexture({ texture: atlas, origin: [left, top] }, alpha, { bytesPerRow: width }, [width, height]);
      return true;
    },
    rn_text_width(text, weight) {
      systemFont(100, weight);
      return writer.measureText(text).width / 100;
    },
    rn_draw_text(text, size, weight) {
      if (!(size >= 1 && size <= 2048)) {
        fail("the size of a text is 1 to 2048 pixels");
        return null;
      }
      systemFont(size, weight);
      const ink = writer.measureText(text);
      const x = Math.floor(-ink.actualBoundingBoxLeft) - 1;
      const y = Math.floor(-ink.actualBoundingBoxAscent) - 1;
      const width = Math.ceil(ink.actualBoundingBoxRight) + 1 - x;
      const height = Math.ceil(ink.actualBoundingBoxDescent) + 1 - y;
      if (!(width <= 16384 && height <= 16384)) {
        fail("the text is too long");
        return null;
      }
      // A new size clears the canvas and its font. The text is black, so only a glyph with colours
      // of its own gives another colour.
      Object.assign(writer.canvas, { width, height });
      systemFont(size, weight);
      writer.fillText(text, -x, -y);
      const rgba = writer.getImageData(0, 0, width, height).data;
      const colors = rgba.some((part, i) => i % 4 !== 3 && part !== 0);
      drawn = { bytes: atlasBytes(rgba, colors), wide: colors ? width * 4 : width, high: height };
      return JSON.stringify({ x, y, width, height, colors, advance: ink.width });
    },
    rn_atlas_write_text(x, y) {
      if (!drawn) return fail("no text was drawn");
      const { bytes, wide, high } = drawn;
      return librift_native.rn_atlas_write(bytes, BigInt(bytes.length), x, y, BigInt(wide), BigInt(high));
    },
    rn_mesh(points, _length) {
      if (points.length === 0 || points.length % TRIANGLE_BYTES !== 0 || points.length > device.limits.maxStorageBufferBindingSize) {
        fail("a mesh has nine numbers for each triangle, and is at most 128 MB");
        return 0n;
      }
      meshes.set(++lastMesh, { bytes: points.slice(), buffer: null, group: null });
      return BigInt(lastMesh);
    },
    rn_mesh_free(number) {
      const mesh = meshes.get(Number(number));
      if (!mesh) return fail("there is no such mesh");
      meshes.delete(Number(number));
      // A scene keeps the meshes it draws.
      if (scene?.runs.some((run) => run.mesh === mesh)) mesh.freed = true;
      else mesh.buffer?.destroy();
      return true;
    },
    rn_scene(bytes, _sceneLength, solidBytes, _length) {
      if (bytes.length !== SCENE_BYTES) return fail(`a scene is ${SCENE_BYTES} bytes`);
      if (solidBytes.length % SOLID_BYTES !== 0) return fail("the length of the solids is wrong");
      if (solidBytes.length > device.limits.maxStorageBufferBindingSize) return fail("a scene has too many solids");
      const numbers = new Float32Array(bytes.slice().buffer);
      if (!(numbers[0] > 0 && numbers[1] > 0)) return fail("the picture of a scene has no size");
      const copy = solidBytes.slice();
      const data = new DataView(copy.buffer);
      // Solids next to each other with one mesh are one draw.
      const runs = [];
      for (let i = 0; i * SOLID_BYTES < copy.length; i++) {
        const mesh = meshes.get(data.getFloat32(i * SOLID_BYTES + SOLID_MESH, true));
        if (!mesh) return fail("a solid has a mesh that does not exist");
        const run = runs.at(-1);
        if (run?.mesh === mesh) run.count++;
        else runs.push({ mesh, first: i, count: 1 });
      }
      if (scene) for (const mesh of new Set(scene.runs.map((run) => run.mesh))) if (mesh.freed) mesh.buffer?.destroy();
      scene = { bytes: numbers, solids: copy, runs };
      sceneWaits = true;
      return true;
    },
    rn_error: () => last,
  };

  await start();
  return {
    libraries: { librift_native },
    /** Chooses the canvas of the next frames, which has `scale` pixels in a point. */
    target(canvas, scale) {
      if (current?.canvas !== canvas || current.scale !== scale) current = { canvas, scale, frame: null };
    },
    /** Draws the last frame again, and gives its pixels: r, g, b, a of each, row by row. */
    async pixels() {
      if (!current?.frame) throw new Error("no frame was drawn");
      const { canvas, scale, frame } = current;
      const { width, height } = canvas;
      const texture = device.createTexture({
        size: [width, height],
        format,
        usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
      });
      const encoder = encode(texture, frame.bytes, frame.size, scale, frame.clear);
      const bytesPerRow = Math.ceil((width * 4) / 256) * 256;
      const buffer = device.createBuffer({ size: bytesPerRow * height, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
      encoder.copyTextureToBuffer({ texture }, { buffer, bytesPerRow }, [width, height]);
      device.queue.submit([encoder.finish()]);
      await buffer.mapAsync(GPUMapMode.READ);
      const mapped = new Uint8Array(buffer.getMappedRange());
      const out = new Uint8Array(width * height * 4);
      for (let y = 0; y < height; y++) out.set(mapped.subarray(y * bytesPerRow, y * bytesPerRow + width * 4), y * width * 4);
      if (format.startsWith("bgra")) {
        for (let i = 0; i < out.length; i += 4) [out[i], out[i + 2]] = [out[i + 2], out[i]];
      }
      buffer.destroy();
      texture.destroy();
      return { width, height, data: out };
    },
    /** Waits until the GPU finished the frames so far. */
    finished: () => device.queue.onSubmittedWorkDone(),
    /** For tests: the device is lost, as after a crash of the GPU. */
    loseDevice: () => device.destroy(),
    destroy() {
      closed = true;
      device.destroy();
    },
  };
}
