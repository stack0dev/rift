"use client";

import React, { useEffect, useRef, useState } from "react";
import { instantiate as instantiate3d } from "@/lib/wasm/rift3d";
import { instantiate as instantiateVision } from "@/lib/wasm/rift_vision";

type DemoTab = "cad" | "vision";

const CAD_MODELS = [
  { id: 0, label: "Controller Housing", parametric: false },
  { id: 1, label: "Mounting Flange", parametric: true },
  { id: 2, label: "Gyro Block", parametric: true },
] as const;

const VISION_VIEWS = [
  { id: 0, label: "Annotated" },
  { id: 1, label: "Canny Edges" },
  { id: 2, label: "Otsu Mask" },
  { id: 3, label: "Input Scene" },
] as const;

const CAD_W = 200;
const CAD_H = 150;
const VISION_W = 220;
const VISION_H = 165;

const moduleCache = new Map<string, Promise<WebAssembly.Module>>();

function loadCompiledModule(url: string): Promise<WebAssembly.Module> {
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

function paintRgbToCanvas(canvas: HTMLCanvasElement | null, rgb: Uint8Array, width: number, height: number): void {
  if (!canvas || rgb.length < width * height * 3) return;
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const img = ctx.createImageData(width, height);
  const dst = img.data;
  const pixels = width * height;
  for (let i = 0, si = 0, di = 0; i < pixels; i++, si += 3, di += 4) {
    dst[di] = rgb[si];
    dst[di + 1] = rgb[si + 1];
    dst[di + 2] = rgb[si + 2];
    dst[di + 3] = 255;
  }
  ctx.putImageData(img, 0, 0);
}

function triggerDownload(bytes: Uint8Array, filename: string, mime: string): void {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

interface SliderRowProps {
  id: string;
  label: string;
  valueText: string;
  min: number;
  max: number;
  step: number;
  value: number;
  onChange: (v: number) => void;
}

function SliderRow({ id, label, valueText, min, max, step, value, onChange }: SliderRowProps) {
  return (
    <label htmlFor={id} className="block">
      <div className="mb-1.5 flex items-baseline justify-between gap-2 text-[13px]">
        <span className="text-muted font-medium">{label}</span>
        <span className="font-mono text-[12.5px] tabular-nums">{valueText}</span>
      </div>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        className="accent-fg w-full cursor-pointer"
      />
    </label>
  );
}

export function WasmPlayground() {
  const [tab, setTab] = useState<DemoTab>("cad");

  // rift-3d state
  const [modelId, setModelId] = useState<number>(1);
  const [azimuth, setAzimuth] = useState<number>(42);
  const [elevation, setElevation] = useState<number>(28);
  const [bolts, setBolts] = useState<number>(6);
  const [boreR, setBoreR] = useState<number>(0.32);
  const [cadMs, setCadMs] = useState<number | null>(null);
  const [cadStatus, setCadStatus] = useState<string>("Loading 73 KB .wasm...");
  const [cadError, setCadError] = useState<string | null>(null);
  const [exportMsg, setExportMsg] = useState<string | null>(null);
  const [exporting, setExporting] = useState<boolean>(false);

  // rift-vision state
  const [viewMode, setViewMode] = useState<number>(0);
  const [rotDeg, setRotDeg] = useState<number>(22);
  const [cannyHigh, setCannyHigh] = useState<number>(0.18);
  const [minVotes, setMinVotes] = useState<number>(26);
  const [visionMs, setVisionMs] = useState<number | null>(null);
  const [visionError, setVisionError] = useState<string | null>(null);
  const [visionStats, setVisionStats] = useState<{
    trueAngle: number;
    estAngle: number;
    otsu: number;
    lines: number;
    blobs: number;
  } | null>(null);

  const cadCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const visionCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const cadGenRef = useRef<number>(0);
  const visionGenRef = useRef<number>(0);
  const mountedRef = useRef<boolean>(true);
  const dragRef = useRef<{ x: number; y: number; az: number; el: number } | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Render rift-3d in browser WebAssembly
  useEffect(() => {
    if (tab !== "cad") return;
    const gen = ++cadGenRef.current;
    let cancelled = false;

    const timer = window.setTimeout(async () => {
      try {
        const wasmMod = await loadCompiledModule("/wasm/rift3d.wasm");
        if (cancelled || gen !== cadGenRef.current) return;
        const t0 = performance.now();
        const cad = await instantiate3d(wasmMod);
        const rgb = cad.render_orbit_rgb(
          BigInt(modelId),
          BigInt(CAD_W),
          BigInt(CAD_H),
          azimuth,
          elevation,
          BigInt(bolts),
          boreR
        );
        if (cancelled || gen !== cadGenRef.current) return;
        const dt = Math.round(performance.now() - t0);
        paintRgbToCanvas(cadCanvasRef.current, rgb, CAD_W, CAD_H);
        setCadMs(dt);
        setCadStatus(`${CAD_W}×${CAD_H} RGB · ${dt} ms`);
        setCadError(null);
      } catch (err) {
        if (cancelled || gen !== cadGenRef.current) return;
        setCadError(err instanceof Error ? err.message : String(err));
      }
    }, 30);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, modelId, azimuth, elevation, bolts, boreR]);

  // Run rift-vision in browser WebAssembly
  useEffect(() => {
    if (tab !== "vision") return;
    const gen = ++visionGenRef.current;
    let cancelled = false;

    const timer = window.setTimeout(async () => {
      try {
        const wasmMod = await loadCompiledModule("/wasm/rift_vision.wasm");
        if (cancelled || gen !== visionGenRef.current) return;
        const t0 = performance.now();
        const vis = await instantiateVision(wasmMod);
        const lowThresh = Math.max(0.02, Number((cannyHigh * 0.45).toFixed(3)));
        const out = vis.analyze_scene(
          BigInt(VISION_W),
          BigInt(VISION_H),
          rotDeg,
          lowThresh,
          cannyHigh,
          BigInt(minVotes),
          BigInt(viewMode)
        );
        if (cancelled || gen !== visionGenRef.current) return;
        const dt = Math.round(performance.now() - t0);
        paintRgbToCanvas(visionCanvasRef.current, out.rgb, Number(out.width), Number(out.height));
        setVisionMs(dt);
        setVisionStats({
          trueAngle: rotDeg,
          estAngle: out.est_angle,
          otsu: out.otsu,
          lines: Number(out.line_count),
          blobs: Number(out.blob_count),
        });
        setVisionError(null);
      } catch (err) {
        if (cancelled || gen !== visionGenRef.current) return;
        setVisionError(err instanceof Error ? err.message : String(err));
      }
    }, 30);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, viewMode, rotDeg, cannyHigh, minVotes]);

  const handleExport = async (fmt: "stl" | "glb") => {
    if (exporting) return;
    setExporting(true);
    setExportMsg(`Meshing ${fmt.toUpperCase()} in WASM...`);
    try {
      const wasmMod = await loadCompiledModule("/wasm/rift3d.wasm");
      const t0 = performance.now();
      const cad = await instantiate3d(wasmMod);
      const res = 24n;
      const bytes =
        fmt === "stl"
          ? cad.export_stl(BigInt(modelId), BigInt(bolts), boreR, res)
          : cad.export_glb(BigInt(modelId), BigInt(bolts), boreR, res);
      if (!mountedRef.current) return;
      const dt = Math.round(performance.now() - t0);
      const name = CAD_MODELS.find((m) => m.id === modelId)?.label.toLowerCase().replace(/\s+/g, "-") ?? "model";
      triggerDownload(bytes, `${name}.${fmt}`, fmt === "stl" ? "model/stl" : "model/gltf-binary");
      setExportMsg(`Exported ${(bytes.byteLength / 1024).toFixed(1)} KB .${fmt} in ${dt} ms`);
    } catch (err) {
      if (!mountedRef.current) return;
      setExportMsg(`Export failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      if (mountedRef.current) {
        setExporting(false);
      }
    }
  };

  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = { x: e.clientX, y: e.clientY, az: azimuth, el: elevation };
  };

  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (!dragRef.current) return;
    const dx = e.clientX - dragRef.current.x;
    const dy = e.clientY - dragRef.current.y;
    const nextAz = (((Math.round(dragRef.current.az + dx * 0.8) % 360) + 360) % 360);
    const nextEl = Math.max(10, Math.min(78, Math.round(dragRef.current.el + dy * 0.45)));
    setAzimuth(nextAz);
    setElevation(nextEl);
  };

  const onPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (dragRef.current) {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      dragRef.current = null;
    }
  };

  const activeModel = CAD_MODELS.find((m) => m.id === modelId) ?? CAD_MODELS[1];

  return (
    <div>
      <div
        role="tablist"
        aria-label="Live WebAssembly demos"
        className="border-rule mb-6 flex flex-wrap gap-1 border-b pb-3"
      >
        <button
          type="button"
          role="tab"
          aria-selected={tab === "cad"}
          onClick={() => setTab("cad")}
          className={`cursor-pointer rounded-md px-3 py-1.5 text-[13.5px] font-medium transition-colors ${
            tab === "cad" ? "bg-fg text-bg" : "text-muted hover:bg-code hover:text-fg"
          }`}
        >
          rift-3d · CAD Raymarcher (73 KB .wasm)
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "vision"}
          onClick={() => setTab("vision")}
          className={`cursor-pointer rounded-md px-3 py-1.5 text-[13.5px] font-medium transition-colors ${
            tab === "vision" ? "bg-fg text-bg" : "text-muted hover:bg-code hover:text-fg"
          }`}
        >
          rift-vision · Computer Vision (40 KB .wasm)
        </button>
      </div>

      {tab === "cad" ? (
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-[1.2fr_0.8fr]">
          <div>
            <div className="border-rule bg-code relative overflow-hidden rounded-[10px] border">
              <canvas
                ref={cadCanvasRef}
                width={CAD_W}
                height={CAD_H}
                onPointerDown={onPointerDown}
                onPointerMove={onPointerMove}
                onPointerUp={onPointerUp}
                onPointerCancel={onPointerUp}
                className="block aspect-[4/3] w-full cursor-grab touch-none active:cursor-grabbing"
                aria-label="Pure-Rift WebAssembly 3D SDF raymarching viewport. Drag to orbit."
              />
              <div className="border-rule bg-bg/90 text-muted pointer-events-none absolute right-2.5 bottom-2.5 rounded border px-2 py-0.5 font-mono text-[11.5px] tabular-nums backdrop-blur-xs">
                {cadError ? "Error" : cadStatus}
              </div>
              <div className="border-rule bg-bg/90 text-faint pointer-events-none absolute bottom-2.5 left-2.5 rounded border px-2 py-0.5 font-mono text-[11.5px] backdrop-blur-xs">
                Drag to orbit
              </div>
            </div>
            {cadError && <p className="text-err mt-2 font-mono text-[12.5px]">{cadError}</p>}
            <p className="text-faint mt-2.5 text-[13px]">
              Zero WebGL, zero backend, zero JS math: every ray, soft shadow, ambient-occlusion tap, and Surface Nets
              triangle runs inside a 73 KB WebAssembly 1.0 binary compiled directly from{" "}
              <code>packages/rift-3d</code>.
            </p>
          </div>

          <div className="border-rule bg-code space-y-5 rounded-[10px] border p-4">
            <div>
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">Parametric Part</div>
              <div className="flex flex-wrap gap-1.5">
                {CAD_MODELS.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => setModelId(m.id)}
                    className={`cursor-pointer rounded-md border px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
                      modelId === m.id
                        ? "border-fg bg-fg text-bg"
                        : "border-rule bg-bg text-muted hover:text-fg"
                    }`}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-3.5">
              <SliderRow
                id="cad-az"
                label="Camera azimuth"
                valueText={`${azimuth}°`}
                min={0}
                max={359}
                step={1}
                value={azimuth}
                onChange={setAzimuth}
              />
              <SliderRow
                id="cad-el"
                label="Camera elevation"
                valueText={`${elevation}°`}
                min={10}
                max={78}
                step={1}
                value={elevation}
                onChange={setElevation}
              />
              {activeModel.parametric && (
                <>
                  <SliderRow
                    id="cad-bolts"
                    label={modelId === 1 ? "Bolt count" : "Vent slots"}
                    valueText={`${bolts}`}
                    min={3}
                    max={12}
                    step={1}
                    value={bolts}
                    onChange={setBolts}
                  />
                  <SliderRow
                    id="cad-bore"
                    label="Center bore radius"
                    valueText={boreR.toFixed(2)}
                    min={0.2}
                    max={0.44}
                    step={0.02}
                    value={boreR}
                    onChange={setBoreR}
                  />
                </>
              )}
            </div>

            <div className="border-rule border-t pt-3.5">
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">
                Watertight Mesh Export (In-Browser WASM)
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={exporting}
                  onClick={() => handleExport("stl")}
                  className="border-rule bg-bg hover:border-fg cursor-pointer rounded-md border px-3 py-1.5 font-mono text-[12.5px] font-medium transition-colors disabled:opacity-50"
                >
                  Download .STL
                </button>
                <button
                  type="button"
                  disabled={exporting}
                  onClick={() => handleExport("glb")}
                  className="border-rule bg-bg hover:border-fg cursor-pointer rounded-md border px-3 py-1.5 font-mono text-[12.5px] font-medium transition-colors disabled:opacity-50"
                >
                  Download .GLB
                </button>
              </div>
              {exportMsg && <p className="text-muted mt-2 font-mono text-[12px]">{exportMsg}</p>}
              {cadMs !== null && !exportMsg && (
                <p className="text-faint mt-2 font-mono text-[11.5px]">
                  Compiled with <code>rift build packages/rift-3d --wasm --js</code>
                </p>
              )}
            </div>
          </div>
        </div>
      ) : (
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-[1.2fr_0.8fr]">
          <div>
            <div className="border-rule bg-code relative overflow-hidden rounded-[10px] border">
              <canvas
                ref={visionCanvasRef}
                width={VISION_W}
                height={VISION_H}
                className="block aspect-[4/3] w-full"
                aria-label="Pure-Rift WebAssembly computer vision output canvas"
              />
              <div className="border-rule bg-bg/90 text-muted pointer-events-none absolute right-2.5 bottom-2.5 rounded border px-2 py-0.5 font-mono text-[11.5px] tabular-nums backdrop-blur-xs">
                {visionError ? "Error" : visionMs !== null ? `${VISION_W}×${VISION_H} · ${visionMs} ms` : "Loading 40 KB .wasm..."}
              </div>
            </div>
            {visionError && <p className="text-err mt-2 font-mono text-[12.5px]">{visionError}</p>}

            <div className="bg-rule border-rule mt-3 grid grid-cols-2 gap-px overflow-hidden rounded-[8px] border sm:grid-cols-4">
              {[
                ["True / Est. Angle", visionStats ? `${visionStats.trueAngle}° / ${visionStats.estAngle.toFixed(1)}°` : "—"],
                ["Otsu Threshold", visionStats ? visionStats.otsu.toFixed(3) : "—"],
                ["Hough Lines", visionStats ? String(visionStats.lines) : "—"],
                ["Connected Blobs", visionStats ? String(visionStats.blobs) : "—"],
              ].map(([k, v]) => (
                <div key={k} className="bg-bg px-3 py-2">
                  <span className="text-faint block text-[11px]">{k}</span>
                  <b className="font-mono text-[13.5px] font-semibold tabular-nums">{v}</b>
                </div>
              ))}
            </div>

            <p className="text-faint mt-2.5 text-[13px]">
              Gaussian blur, Sobel gradients, Canny NMS + BFS hysteresis, 4× circular Manhattan orientation, Standard
              Hough lines, Otsu binarization, morphology, and <code>O(B log B)</code> connected components in a 40 KB
              pure-Rift <code>.wasm</code> binary.
            </p>
          </div>

          <div className="border-rule bg-code space-y-5 rounded-[10px] border p-4">
            <div>
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">Pipeline Stage</div>
              <div className="flex flex-wrap gap-1.5">
                {VISION_VIEWS.map((v) => (
                  <button
                    key={v.id}
                    type="button"
                    onClick={() => setViewMode(v.id)}
                    className={`cursor-pointer rounded-md border px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
                      viewMode === v.id
                        ? "border-fg bg-fg text-bg"
                        : "border-rule bg-bg text-muted hover:text-fg"
                    }`}
                  >
                    {v.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-3.5">
              <SliderRow
                id="vis-rot"
                label="Building rotation"
                valueText={`${rotDeg}°`}
                min={0}
                max={85}
                step={1}
                value={rotDeg}
                onChange={setRotDeg}
              />
              <SliderRow
                id="vis-canny"
                label="Canny high threshold"
                valueText={cannyHigh.toFixed(2)}
                min={0.08}
                max={0.45}
                step={0.01}
                value={cannyHigh}
                onChange={setCannyHigh}
              />
              <SliderRow
                id="vis-votes"
                label="Hough min votes"
                valueText={`${minVotes}`}
                min={10}
                max={55}
                step={1}
                value={minVotes}
                onChange={setMinVotes}
              />
            </div>

            <div className="border-rule border-t pt-3.5">
              <p className="text-faint font-mono text-[11.5px]">
                Overlay: cyan = Hough lines, green = blob bounds, amber = centroids. Compiled with{" "}
                <code>rift build packages/rift-vision --wasm --js</code>.
              </p>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
