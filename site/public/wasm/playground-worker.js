// Web Worker executing pure-Rift WebAssembly modules off the main thread.
// Keeps one persistent instance per module thanks to Rift's WASM RC free-list
// allocator so interactive slider/drag updates run in bounded constant memory.

import { instantiate as instantiate3d } from "./rift3d.js";
import { instantiate as instantiateVision } from "./rift_vision.js";

const moduleCache = new Map();
const instanceCache = new Map();
const latestGen = { cad: 0, vision: 0 };

function loadCompiledModule(url) {
  let cached = moduleCache.get(url);
  if (!cached) {
    cached = (async () => {
      const resp = await fetch(url);
      if (!resp.ok) {
        throw new Error(`Failed to fetch ${url} (HTTP ${resp.status})`);
      }
      const bytes = await resp.arrayBuffer();
      return await WebAssembly.compile(bytes);
    })().catch((err) => {
      moduleCache.delete(url);
      throw err;
    });
    moduleCache.set(url, cached);
  }
  return cached;
}

function getPersistentInstance(url, instantiateFn) {
  let cached = instanceCache.get(url);
  if (!cached) {
    cached = (async () => {
      const wasmMod = await loadCompiledModule(url);
      return await instantiateFn(wasmMod);
    })().catch((err) => {
      instanceCache.delete(url);
      throw err;
    });
    instanceCache.set(url, cached);
  }
  return cached;
}

function ownedBytes(arr) {
  return arr.byteOffset === 0 && arr.byteLength === arr.buffer.byteLength
    ? arr
    : arr.slice();
}

self.onmessage = async (event) => {
  const msg = event.data;
  if (!msg || typeof msg !== "object") return;

  if (msg.type === "cad-render") {
    latestGen.cad = Math.max(latestGen.cad, msg.gen);
    try {
      const cad = await getPersistentInstance("/wasm/rift3d.wasm", instantiate3d);
      if (msg.gen < latestGen.cad) {
        self.postMessage({ type: "cad-skipped", gen: msg.gen });
        return;
      }
      const t0 = performance.now();
      const rgb = ownedBytes(
        cad.render_orbit_rgb(
          BigInt(msg.modelId),
          BigInt(msg.width),
          BigInt(msg.height),
          msg.azimuth,
          msg.elevation,
          BigInt(msg.bolts),
          msg.boreR
        )
      );
      if (msg.gen < latestGen.cad) {
        self.postMessage({ type: "cad-skipped", gen: msg.gen });
        return;
      }
      const ms = Math.round(performance.now() - t0);
      self.postMessage(
        {
          type: "cad-render",
          gen: msg.gen,
          width: msg.width,
          height: msg.height,
          rgb,
          ms,
        },
        [rgb.buffer]
      );
    } catch (err) {
      instanceCache.delete("/wasm/rift3d.wasm");
      self.postMessage({
        type: "cad-error",
        gen: msg.gen,
        error: err instanceof Error ? err.message : String(err),
      });
    }
    return;
  }

  if (msg.type === "cad-export") {
    try {
      const cad = await getPersistentInstance("/wasm/rift3d.wasm", instantiate3d);
      const t0 = performance.now();
      const raw =
        msg.fmt === "stl"
          ? cad.export_stl(BigInt(msg.modelId), BigInt(msg.bolts), msg.boreR, BigInt(msg.res))
          : cad.export_glb(BigInt(msg.modelId), BigInt(msg.bolts), msg.boreR, BigInt(msg.res));
      const bytes = ownedBytes(raw);
      const ms = Math.round(performance.now() - t0);
      self.postMessage(
        {
          type: "cad-export",
          id: msg.id,
          fmt: msg.fmt,
          modelId: msg.modelId,
          bytes,
          ms,
        },
        [bytes.buffer]
      );
    } catch (err) {
      instanceCache.delete("/wasm/rift3d.wasm");
      self.postMessage({
        type: "cad-export-error",
        id: msg.id,
        error: err instanceof Error ? err.message : String(err),
      });
    }
    return;
  }

  if (msg.type === "vision-render") {
    latestGen.vision = Math.max(latestGen.vision, msg.gen);
    try {
      const vis = await getPersistentInstance("/wasm/rift_vision.wasm", instantiateVision);
      if (msg.gen < latestGen.vision) {
        self.postMessage({ type: "vision-skipped", gen: msg.gen });
        return;
      }
      const t0 = performance.now();
      const out = vis.analyze_scene(
        BigInt(msg.width),
        BigInt(msg.height),
        msg.rotDeg,
        msg.lowThresh,
        msg.highThresh,
        BigInt(msg.minVotes),
        BigInt(msg.viewMode)
      );
      if (msg.gen < latestGen.vision) {
        self.postMessage({ type: "vision-skipped", gen: msg.gen });
        return;
      }
      const rgb = ownedBytes(out.rgb);
      const ms = Math.round(performance.now() - t0);
      self.postMessage(
        {
          type: "vision-render",
          gen: msg.gen,
          width: Number(out.width),
          height: Number(out.height),
          rgb,
          trueAngle: msg.rotDeg,
          estAngle: out.est_angle,
          otsu: out.otsu,
          lines: Number(out.line_count),
          blobs: Number(out.blob_count),
          ms,
        },
        [rgb.buffer]
      );
    } catch (err) {
      instanceCache.delete("/wasm/rift_vision.wasm");
      self.postMessage({
        type: "vision-error",
        gen: msg.gen,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  }
};
