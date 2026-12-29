// The library `librift_gpu` of gpu.rift for a web page: the calls of WebGPU that a renderer in Rift needs, with a
// number for each thing. Rift describes what it makes as JSON, and gives the commands of a frame as numbers.

/** The commands of a frame, as in gpu.rift. */
const COMMAND = { pass: 1, pipeline: 2, group: 3, draw: 4, end: 5, compute: 6, dispatch: 7, index: 8, drawIndexed: 9, drawIndirect: 10, drawIndexedIndirect: 11, dispatchIndirect: 12 };

export function hasWebGpu() {
  return Boolean(globalThis.navigator?.gpu);
}

/** Starts WebGPU on a canvas. `shaders` has the text of each file by its name.
 * `onError` gets the errors of the device. With
 * `measure`, `spent()` has the time that each pass of the last measured frame took on the GPU, and `timeWithout()` draws
 * the last frames again. */
export async function createHost({ canvas, shaders, onError, measure = false }) {
  const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw new Error("This computer has no GPU that WebGPU can use.");
  const clock = measure && adapter.features.has("timestamp-query");
  // Without the second one, a draw whose numbers are in a buffer has to start with the first time.
  const wanted = [...(clock ? ["timestamp-query"] : []), "indirect-first-instance"];
  const device = await adapter.requestDevice({ requiredFeatures: wanted.filter((name) => adapter.features.has(name)) });
  let failed = "";
  const report = (text) => {
    failed ||= text;
    onError(new Error(text));
  };
  device.addEventListener("uncapturederror", (e) => report(e.error.message));
  device.lost.then((e) => {
    if (e.reason !== "destroyed") report("The GPU stopped.");
  });
  const format = navigator.gpu.getPreferredCanvasFormat();
  const context = canvas.getContext("webgpu");
  context.configure({ device, format, alphaMode: "opaque" });

  const things = new Map();
  const modules = new Map();
  let last = 0;
  const keep = (thing) => {
    things.set(++last, thing);
    return BigInt(last);
  };
  const get = (id) => {
    const thing = things.get(Number(id));
    if (thing === undefined) throw new Error(`There is no thing ${id} on the GPU.`);
    return thing;
  };

  const BUFFER = {
    uniform: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
    storage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
    index: GPUBufferUsage.INDEX | GPUBufferUsage.COPY_DST,
    shared: GPUBufferUsage.STORAGE | GPUBufferUsage.INDIRECT | GPUBufferUsage.INDEX | GPUBufferUsage.COPY_DST,
  };
  const TEXTURE = {
    sample: GPUTextureUsage.TEXTURE_BINDING,
    draw: GPUTextureUsage.RENDER_ATTACHMENT,
    store: GPUTextureUsage.STORAGE_BINDING,
    write: GPUTextureUsage.COPY_DST,
    pass: 0,
  };

  function moduleOf(name) {
    if (!modules.has(name)) {
      const code = shaders[name];
      if (code === undefined) throw new Error(`There is no shader ${name}.`);
      const module = device.createShaderModule({ label: name, code: `${shaders["common.wgsl"]}\n${code}` });
      module.getCompilationInfo().then(({ messages }) => {
        const before = shaders["common.wgsl"].split("\n").length;
        for (const m of messages) if (m.type === "error") report(`${name}:${m.lineNum - before}: ${m.message}`);
      });
      modules.set(name, module);
    }
    return modules.get(name);
  }

  const target = (view) => (view.canvas ? context.getCurrentTexture().createView() : view);
  const pieces = ({ texture, ...how }) => (texture === 0 ? { canvas: true } : get(texture).createView(how));

  // The times of the passes of a frame, in nanoseconds. A frame is measured when the times of the one before are read.
  const PASSES = 32;
  const timer = clock && {
    queries: device.createQuerySet({ type: "timestamp", count: PASSES * 2 }),
    resolved: device.createBuffer({ size: PASSES * 16, usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC }),
    read: device.createBuffer({ size: PASSES * 16, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST }),
    busy: false,
    spent: [],
  };
  function readTimer(count) {
    timer.busy = true;
    timer.read.mapAsync(GPUMapMode.READ).then(() => {
      const t = new BigInt64Array(timer.read.getMappedRange());
      timer.spent = Array.from({ length: count }, (_, i) => Number(t[i * 2 + 1] - t[i * 2]) / 1e6);
      timer.read.unmap();
      timer.busy = false;
    }, () => {});
  }

  // The commands of the last frames. The shadow maps take turns, and `FRAMES` frames have each of them in its share.
  const FRAMES = 4;
  const frames = [];

  /** Gives a list of commands to the GPU. The draws of the vertex shaders in `without` are left out. */
  function submit(c, without = new Set()) {
    const encoder = device.createCommandEncoder();
    const timed = timer && !timer.busy;
    let count = 0;
    let pass = null;
    let drawn = true; // whether the draws of the pipeline in use are done
    for (let i = 0; i < c.length; ) {
      switch (c[i]) {
        case COMMAND.pass: {
          const { colorAttachments, ...how } = get(c[i + 1]);
          pass = encoder.beginRenderPass({
            ...how,
            colorAttachments: colorAttachments.map((a) => ({ ...a, view: target(a.view), resolveTarget: a.resolveTarget && target(a.resolveTarget) })),
            ...(timed && count < PASSES && {
              timestampWrites: { querySet: timer.queries, beginningOfPassWriteIndex: count * 2, endOfPassWriteIndex: count++ * 2 + 1 },
            }),
          });
          i += 2;
          break;
        }
        case COMMAND.compute:
          pass = encoder.beginComputePass();
          i += 1;
          break;
        case COMMAND.pipeline: {
          const pipeline = get(c[i + 1]);
          drawn = !without.has(pipeline.label);
          pass.setPipeline(pipeline);
          i += 2;
          break;
        }
        case COMMAND.group:
          pass.setBindGroup(c[i + 1], get(c[i + 2]));
          i += 3;
          break;
        case COMMAND.draw:
          if (drawn) pass.draw(c[i + 1], c[i + 2], 0, c[i + 3]);
          i += 4;
          break;
        case COMMAND.index:
          pass.setIndexBuffer(get(c[i + 1]), "uint32");
          i += 2;
          break;
        case COMMAND.drawIndexed:
          if (drawn) pass.drawIndexed(c[i + 1], c[i + 2], 0, 0, c[i + 3]);
          i += 4;
          break;
        case COMMAND.drawIndirect:
          if (drawn) pass.drawIndirect(get(c[i + 1]), c[i + 2]);
          i += 3;
          break;
        case COMMAND.drawIndexedIndirect:
          if (drawn) pass.drawIndexedIndirect(get(c[i + 1]), c[i + 2]);
          i += 3;
          break;
        case COMMAND.dispatchIndirect:
          pass.dispatchWorkgroupsIndirect(get(c[i + 1]), c[i + 2]);
          i += 3;
          break;
        case COMMAND.dispatch:
          pass.dispatchWorkgroups(c[i + 1], c[i + 2], c[i + 3]);
          i += 4;
          break;
        case COMMAND.end:
          pass.end();
          i += 1;
          break;
        default:
          throw new Error(`There is no command ${c[i]}.`);
      }
    }
    if (count > 0) {
      encoder.resolveQuerySet(timer.queries, 0, count * 2, timer.resolved, 0);
      encoder.copyBufferToBuffer(timer.resolved, 0, timer.read, 0, PASSES * 16);
    }
    device.queue.submit([encoder.finish()]);
    if (count > 0) readTimer(count);
  }

  /** The mean milliseconds that the GPU needs for one of the last frames, without the draws of some vertex shaders. */
  async function timeWithout(names, turns) {
    const without = new Set(names);
    await device.queue.onSubmittedWorkDone();
    const begun = performance.now();
    for (let i = 0; i < turns; i++) for (const commands of frames) submit(commands, without);
    await device.queue.onSubmittedWorkDone();
    return (performance.now() - begun) / (turns * frames.length);
  }

  const librift_gpu = {
    gp_buffer(kind, bytes, _length) {
      const buffer = device.createBuffer({ size: Math.ceil(bytes.length / 4) * 4, usage: BUFFER[kind] });
      device.queue.writeBuffer(buffer, 0, bytes);
      return keep(buffer);
    },
    gp_room: (kind, length) => keep(device.createBuffer({ size: Math.ceil(Number(length) / 4) * 4, usage: BUFFER[kind] })),
    gp_write_at(id, at, bytes, _length) {
      device.queue.writeBuffer(get(id), Number(at), bytes);
    },
    gp_write(id, bytes, _length) {
      device.queue.writeBuffer(get(id), 0, bytes);
    },
    gp_texture(text) {
      const { usage, ...how } = JSON.parse(text);
      return keep(device.createTexture({ ...how, usage: usage.reduce((all, name) => all | TEXTURE[name], 0) }));
    },
    gp_texture_write(id, bytes, _length, mip, row, layer) {
      const texture = get(id);
      const size = [texture.width >> Number(mip), texture.height >> Number(mip)];
      device.queue.writeTexture({ texture, mipLevel: Number(mip), origin: [0, 0, Number(layer)] }, bytes, { bytesPerRow: Number(row) }, size);
    },
    gp_sampler: (text) => keep(device.createSampler(JSON.parse(text))),
    gp_layout(text) {
      const entries = JSON.parse(text).map((entry) => ({
        ...entry,
        // A vertex shader cannot write.
        visibility: GPUShaderStage.FRAGMENT | GPUShaderStage.COMPUTE | (entry.storageTexture || entry.buffer?.type === "storage" ? 0 : GPUShaderStage.VERTEX),
      }));
      return keep(device.createBindGroupLayout({ entries }));
    },
    gp_group(layout, text) {
      const entries = JSON.parse(text).map(({ binding, buffer, texture, sampler }) => {
        if (buffer) return { binding, resource: { buffer: get(buffer) } };
        if (texture) return { binding, resource: pieces(texture) };
        return { binding, resource: get(sampler) };
      });
      return keep(device.createBindGroup({ layout: get(layout), entries }));
    },
    gp_pipeline(text) {
      const { shader, layouts, vertex, fragment, compute, targets, ...how } = JSON.parse(text);
      const module = moduleOf(shader);
      const layout = device.createPipelineLayout({ bindGroupLayouts: layouts.map(get) });
      if (compute) return keep(device.createComputePipeline({ layout, compute: { module, entryPoint: compute } }));
      return keep(device.createRenderPipeline({
        label: vertex,
        layout,
        vertex: { module, entryPoint: vertex },
        ...(fragment && {
          fragment: { module, entryPoint: fragment, targets: targets.map((t) => (t.format === "canvas" ? { ...t, format } : t)) },
        }),
        ...how,
      }));
    },
    gp_pass(text) {
      const { colors, depth } = JSON.parse(text);
      return keep({
        colorAttachments: colors.map(({ view, resolve, ...how }) => ({ ...how, view: pieces(view), ...(resolve && { resolveTarget: pieces(resolve) }) })),
        ...(depth && { depthStencilAttachment: { ...depth, view: pieces(depth.view) } }),
      });
    },
    gp_free(id) {
      get(id).destroy?.();
      things.delete(Number(id));
    },
    /** Does the commands of a frame. */
    gp_submit(bytes, _length) {
      if (failed) return false;
      const commands = new Float32Array(bytes.slice().buffer);
      if (measure) {
        frames.push(commands);
        if (frames.length > FRAMES) frames.shift();
      }
      submit(commands);
      return true;
    },
    gp_error: () => failed,
  };
  return {
    libraries: { librift_gpu },
    /** The milliseconds of each pass on the GPU. */
    spent: () => timer?.spent ?? [],
    timeWithout,
    /** Waits until the GPU did all that it got. */
    finished: () => device.queue.onSubmittedWorkDone(),
    destroy: () => device.destroy(),
  };
}
