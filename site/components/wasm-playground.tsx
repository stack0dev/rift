"use client";

import React, { useEffect, useLayoutEffect, useRef, useState } from "react";

import { ExampleTabs } from "@/components/example-tabs";
import { ConfigDemo } from "@/components/config-demo";
import { RiftUiDemo } from "@/components/rift-ui-demo";

const DEMOS = [
  { id: "cad", label: "3D modeling" },
  { id: "vision", label: "Computer vision" },
  { id: "ui", label: "Task board" },
  { id: "config", label: "Config check" },
] as const;
type DemoTab = typeof DEMOS[number]["id"];

const useIsomorphicLayoutEffect = typeof window !== "undefined" ? useLayoutEffect : useEffect;

const CAD_MODELS = [
  { id: 0, label: "Controller Housing", parametric: false },
  { id: 1, label: "Mounting Flange", parametric: true },
  { id: 2, label: "Gyro Block", parametric: true },
] as const;

const VISION_VIEWS = [
  { id: 0, label: "Result" },
  { id: 1, label: "Edges" },
  { id: 2, label: "Shapes" },
  { id: 3, label: "Original" },
] as const;

// The part is drawn small while a control moves, then at full size when the controls rest.
// 640x480 and 360x270 are the largest frames the two Wasm modules draw.
const CAD_DRAFT_W = 200;
const CAD_DRAFT_H = 150;
const CAD_W = 640;
const CAD_H = 480;
const CAD_FULL_DELAY_MS = 250;
const VISION_W = 360;
const VISION_H = 270;
// Fixed settings for the edge and line detectors.
const EDGE_HIGH = 0.18;
const EDGE_LOW = 0.081;
const LINE_MIN_VOTES = 26;

interface CadRenderReq {
  type: "cad-render";
  gen: number;
  modelId: number;
  width: number;
  height: number;
  azimuth: number;
  elevation: number;
  bolts: number;
  boreR: number;
}

interface VisionRenderReq {
  type: "vision-render";
  gen: number;
  width: number;
  height: number;
  rotDeg: number;
  lowThresh: number;
  highThresh: number;
  minVotes: number;
  viewMode: number;
}

type WorkerResponse =
  | { type: "cad-render"; gen: number; width: number; height: number; rgb: Uint8Array; ms: number }
  | { type: "cad-skipped"; gen: number }
  | { type: "cad-error"; gen: number; error: string }
  | { type: "cad-export"; id: number; fmt: "stl" | "glb"; modelId: number; bytes: Uint8Array; ms: number }
  | { type: "cad-export-error"; id: number; error: string }
  | {
      type: "vision-render";
      gen: number;
      width: number;
      height: number;
      rgb: Uint8Array;
      trueAngle: number;
      estAngle: number;
      otsu: number;
      lines: number;
      blobs: number;
      ms: number;
    }
  | { type: "vision-skipped"; gen: number }
  | { type: "vision-error"; gen: number; error: string };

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
        className="accent-signal w-full cursor-pointer"
      />
    </label>
  );
}

/** The demos behind a tab list. Pass `only` to show one demo without the tabs. */
export function WasmPlayground({ only }: { only?: DemoTab }) {
  const [tab, setTab] = useState<DemoTab>(only ?? "cad");
  const panel = (id: DemoTab) => ({
    id: "panel-" + id,
    hidden: tab !== id,
    ...(only ? {} : { role: "tabpanel", "aria-labelledby": id === "ui" ? "ui" : "tab-" + id }),
  });
  const [activated, setActivated] = useState<boolean>(false);

  const [uiLoaded, setUiLoaded] = useState(false);
  useEffect(() => {
    if (tab === "ui") setUiLoaded(true);
  }, [tab]);

  // rift-3d state (per-model parameters so each slider exposes effective bounds with no dead range)
  const [modelId, setModelId] = useState<number>(1);
  const [azimuth, setAzimuth] = useState<number>(42);
  const [elevation, setElevation] = useState<number>(28);
  const [flangeBolts, setFlangeBolts] = useState<number>(6);
  const [flangeBore, setFlangeBore] = useState<number>(0.32);
  const [gyroSlots, setGyroSlots] = useState<number>(6);
  const [gyroBore, setGyroBore] = useState<number>(0.32);
  const [cadStatus, setCadStatus] = useState<string>("Loading model...");
  const [cadError, setCadError] = useState<string | null>(null);
  const [exportMsg, setExportMsg] = useState<string | null>(null);
  const [exporting, setExporting] = useState<boolean>(false);

  // rift-vision state
  const [viewMode, setViewMode] = useState<number>(0);
  const [rotDeg, setRotDeg] = useState<number>(22);
  const [visionMs, setVisionMs] = useState<number | null>(null);
  const [visionError, setVisionError] = useState<string | null>(null);
  const [visionStats, setVisionStats] = useState<{
    trueAngle: number;
    estAngle: number;
    otsu: number;
    lines: number;
    blobs: number;
  } | null>(null);

  const rootRef = useRef<HTMLDivElement | null>(null);
  const cadCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const visionCanvasRef = useRef<HTMLCanvasElement | null>(null);

  const workerRef = useRef<Worker | null>(null);
  // A second worker draws the full-size frame, so a slow frame does not hold back the small ones.
  const fullWorkerRef = useRef<Worker | null>(null);
  const fullBusyRef = useRef<boolean>(false);
  const fullPendingRef = useRef<CadRenderReq | null>(null);
  const fullPaintedGenRef = useRef<number>(0);
  const cadGenRef = useRef<number>(0);
  const visionGenRef = useRef<number>(0);
  const cadBusyRef = useRef<boolean>(false);
  const visionBusyRef = useRef<boolean>(false);
  const cadPendingRef = useRef<CadRenderReq | null>(null);
  const visionPendingRef = useRef<VisionRenderReq | null>(null);
  const exportReqIdRef = useRef<number>(0);
  const mountedRef = useRef<boolean>(true);
  const dragRef = useRef<{ pointerId: number; x: number; y: number; az: number; el: number } | null>(null);

  const activeBolts = modelId === 2 ? gyroSlots : flangeBolts;
  const activeBore = modelId === 2 ? gyroBore : flangeBore;

  // Defer WASM fetch + worker startup until the playground nears the viewport
  useEffect(() => {
    mountedRef.current = true;
    const node = rootRef.current;
    if (!node || typeof IntersectionObserver === "undefined") {
      setActivated(true);
      return () => {
        mountedRef.current = false;
      };
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setActivated(true);
          observer.disconnect();
        }
      },
      { rootMargin: "300px" }
    );
    observer.observe(node);
    return () => {
      mountedRef.current = false;
      observer.disconnect();
    };
  }, []);

  const ensureWorker = (): Worker | null => {
    if (typeof Worker === "undefined") {
      return null;
    }
    if (workerRef.current) return workerRef.current;
    const worker = new Worker("/wasm/playground-worker.js", { type: "module" });
    worker.onmessage = (event: MessageEvent<WorkerResponse>) => {
      if (!mountedRef.current) return;
      const msg = event.data;

      if (msg.type === "cad-render" || msg.type === "cad-skipped" || msg.type === "cad-error") {
        cadBusyRef.current = false;
        if (msg.type === "cad-render" && msg.gen === cadGenRef.current) {
          if (fullPaintedGenRef.current !== msg.gen) {
            paintRgbToCanvas(cadCanvasRef.current, msg.rgb, msg.width, msg.height);
            setCadStatus(`${msg.width}×${msg.height} px in ${msg.ms} ms`);
          }
          setCadError(null);
        } else if (msg.type === "cad-error" && msg.gen === cadGenRef.current) {
          setCadError(msg.error);
        }
        const nextCad = cadPendingRef.current;
        if (nextCad) {
          cadPendingRef.current = null;
          cadBusyRef.current = true;
          worker.postMessage(nextCad);
        }
        return;
      }

      if (msg.type === "vision-render" || msg.type === "vision-skipped" || msg.type === "vision-error") {
        visionBusyRef.current = false;
        if (msg.type === "vision-render" && msg.gen === visionGenRef.current) {
          paintRgbToCanvas(visionCanvasRef.current, msg.rgb, msg.width, msg.height);
          setVisionMs(msg.ms);
          setVisionStats({
            trueAngle: msg.trueAngle,
            estAngle: msg.estAngle,
            otsu: msg.otsu,
            lines: msg.lines,
            blobs: msg.blobs,
          });
          setVisionError(null);
        } else if (msg.type === "vision-error" && msg.gen === visionGenRef.current) {
          setVisionError(msg.error);
        }
        const nextVis = visionPendingRef.current;
        if (nextVis) {
          visionPendingRef.current = null;
          visionBusyRef.current = true;
          worker.postMessage(nextVis);
        }
        return;
      }

      if (msg.type === "cad-export" && msg.id === exportReqIdRef.current) {
        const name = CAD_MODELS.find((m) => m.id === msg.modelId)?.label.toLowerCase().replace(/\s+/g, "-") ?? "model";
        triggerDownload(msg.bytes, `${name}.${msg.fmt}`, msg.fmt === "stl" ? "model/stl" : "model/gltf-binary");
        setExportMsg(`Exported ${(msg.bytes.byteLength / 1024).toFixed(1)} KB .${msg.fmt} in ${msg.ms} ms`);
        setExporting(false);
        return;
      }

      if (msg.type === "cad-export-error" && msg.id === exportReqIdRef.current) {
        setExportMsg(`Export failed: ${msg.error}`);
        setExporting(false);
      }
    };
    worker.onerror = (event) => {
      if (workerRef.current === worker) {
        workerRef.current = null;
      }
      worker.terminate();
      if (!mountedRef.current) return;
      const errText = event.message || "WebAssembly worker failed to load";
      cadBusyRef.current = false;
      visionBusyRef.current = false;
      cadPendingRef.current = null;
      visionPendingRef.current = null;
      setCadError(errText);
      setVisionError(errText);
      setExporting(false);
    };
    workerRef.current = worker;
    return worker;
  };

  const ensureFullWorker = (): Worker | null => {
    if (typeof Worker === "undefined") return null;
    if (fullWorkerRef.current) return fullWorkerRef.current;
    const worker = new Worker("/wasm/playground-worker.js", { type: "module" });
    worker.onmessage = (event: MessageEvent<WorkerResponse>) => {
      if (!mountedRef.current) return;
      const msg = event.data;
      if (msg.type !== "cad-render" && msg.type !== "cad-skipped" && msg.type !== "cad-error") return;
      fullBusyRef.current = false;
      if (msg.type === "cad-render" && msg.gen === cadGenRef.current) {
        fullPaintedGenRef.current = msg.gen;
        paintRgbToCanvas(cadCanvasRef.current, msg.rgb, msg.width, msg.height);
        setCadStatus(`${msg.width}×${msg.height} px in ${msg.ms} ms`);
      }
      const next = fullPendingRef.current;
      if (next) {
        fullPendingRef.current = null;
        fullBusyRef.current = true;
        worker.postMessage(next);
      }
    };
    // The small frame stays on the canvas if the full-size frame fails.
    worker.onerror = () => {
      if (fullWorkerRef.current === worker) fullWorkerRef.current = null;
      worker.terminate();
      fullBusyRef.current = false;
      fullPendingRef.current = null;
    };
    fullWorkerRef.current = worker;
    return worker;
  };

  useEffect(() => {
    return () => {
      workerRef.current?.terminate();
      workerRef.current = null;
      fullWorkerRef.current?.terminate();
      fullWorkerRef.current = null;
    };
  }, []);

  // Dispatch rift-3d render off the main thread; commit-phase layout effect invalidates stale frames synchronously
  useIsomorphicLayoutEffect(() => {
    if (!activated || tab !== "cad") return;
    const gen = ++cadGenRef.current;
    let cancelled = false;
    const view = {
      type: "cad-render" as const,
      gen,
      modelId,
      azimuth,
      elevation,
      bolts: activeBolts,
      boreR: activeBore,
    };

    const timer = window.setTimeout(() => {
      if (cancelled || gen !== cadGenRef.current) return;
      const worker = ensureWorker();
      if (!worker) {
        setCadError("Web Workers are unavailable in this browser.");
        return;
      }
      const req: CadRenderReq = { ...view, width: CAD_DRAFT_W, height: CAD_DRAFT_H };
      if (cadBusyRef.current) {
        cadPendingRef.current = req;
      } else {
        cadBusyRef.current = true;
        worker.postMessage(req);
      }
    }, 20);

    const fullTimer = window.setTimeout(() => {
      if (cancelled || gen !== cadGenRef.current) return;
      const worker = ensureFullWorker();
      if (!worker) return;
      const req: CadRenderReq = { ...view, width: CAD_W, height: CAD_H };
      if (fullBusyRef.current) {
        fullPendingRef.current = req;
      } else {
        fullBusyRef.current = true;
        worker.postMessage(req);
      }
    }, CAD_FULL_DELAY_MS);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      window.clearTimeout(fullTimer);
    };
  }, [activated, tab, modelId, azimuth, elevation, activeBolts, activeBore]);

  // Dispatch rift-vision pipeline off the main thread
  useIsomorphicLayoutEffect(() => {
    if (!activated || tab !== "vision") return;
    const gen = ++visionGenRef.current;
    let cancelled = false;

    const timer = window.setTimeout(() => {
      if (cancelled || gen !== visionGenRef.current) return;
      const worker = ensureWorker();
      if (!worker) {
        setVisionError("Web Workers are unavailable in this browser.");
        return;
      }
      const req: VisionRenderReq = {
        type: "vision-render",
        gen,
        width: VISION_W,
        height: VISION_H,
        rotDeg,
        lowThresh: EDGE_LOW,
        highThresh: EDGE_HIGH,
        minVotes: LINE_MIN_VOTES,
        viewMode,
      };
      if (visionBusyRef.current) {
        visionPendingRef.current = req;
      } else {
        visionBusyRef.current = true;
        worker.postMessage(req);
      }
    }, 20);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [activated, tab, viewMode, rotDeg]);

  const handleExport = (fmt: "stl" | "glb") => {
    if (exporting) return;
    const worker = ensureWorker();
    if (!worker) {
      setExportMsg("Export failed: Web Workers are unavailable in this browser.");
      return;
    }
    const id = ++exportReqIdRef.current;
    setExporting(true);
    setExportMsg(`Meshing ${fmt.toUpperCase()} in WASM worker...`);
    worker.postMessage({
      type: "cad-export",
      id,
      fmt,
      modelId,
      bolts: activeBolts,
      boreR: activeBore,
      res: 24,
    });
  };

  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (dragRef.current !== null) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = { pointerId: e.pointerId, x: e.clientX, y: e.clientY, az: azimuth, el: elevation };
  };

  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (!drag || e.pointerId !== drag.pointerId) return;
    const dx = e.clientX - drag.x;
    const dy = e.clientY - drag.y;
    const nextAz = (((Math.round(drag.az + dx * 0.8) % 360) + 360) % 360);
    const nextEl = Math.max(10, Math.min(78, Math.round(drag.el + dy * 0.45)));
    setAzimuth(nextAz);
    setElevation(nextEl);
  };

  const endDrag = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (!drag || e.pointerId !== drag.pointerId) return;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    dragRef.current = null;
  };

  const activeModel = CAD_MODELS.find((m) => m.id === modelId) ?? CAD_MODELS[1];

  return (
    <div ref={rootRef}>
      {!only && <ExampleTabs label="Live WebAssembly demos" tabs={DEMOS} active={tab} onSelect={setTab} />}
      <div {...panel("config")}>
        <ConfigDemo active={tab === "config"} />
      </div>
      <div {...panel("ui")}>
        <p className="text-muted mb-5">
          Add a task or complete one. The right side shows each change that Rift sends to the page.
        </p>
        {uiLoaded && <RiftUiDemo />}
      </div>

      <div {...panel("cad")}>
        <p className="text-muted mb-5">
          Drag the part to turn it. Change the holes. Then download the mesh.
        </p>
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-[1.2fr_0.8fr]">
          <div>
            <div className="border-rule bg-code relative overflow-hidden rounded-xs border">
              <canvas
                ref={cadCanvasRef}
                width={CAD_W}
                height={CAD_H}
                onPointerDown={onPointerDown}
                onPointerMove={onPointerMove}
                onPointerUp={endDrag}
                onPointerCancel={endDrag}
                onLostPointerCapture={endDrag}
                className="block aspect-[4/3] w-full cursor-grab touch-none active:cursor-grabbing"
                aria-label="3D view of the part. Drag to rotate it."
              />
              <div className="border-rule bg-bg/90 text-muted pointer-events-none absolute right-2.5 bottom-2.5 rounded-xs border px-2 py-0.5 font-mono text-[11.5px] tabular-nums backdrop-blur-xs">
                {cadError ? "Error" : cadStatus}
              </div>
            </div>
            {cadError && <p className="text-err mt-2 font-mono text-[12.5px]">{cadError}</p>}
          </div>

          <div className="border-rule bg-code space-y-5 rounded-xs border p-4">
            <div>
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">Part</div>
              <div className="flex flex-wrap gap-1.5">
                {CAD_MODELS.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => setModelId(m.id)}
                    className={`cursor-pointer rounded-xs border px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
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
                label="Turn"
                valueText={`${azimuth}°`}
                min={0}
                max={359}
                step={1}
                value={azimuth}
                onChange={setAzimuth}
              />
              <SliderRow
                id="cad-el"
                label="Tilt"
                valueText={`${elevation}°`}
                min={10}
                max={78}
                step={1}
                value={elevation}
                onChange={setElevation}
              />
              {activeModel.parametric && modelId === 1 && (
                <>
                  <SliderRow
                    id="cad-flange-bolts"
                    label="Bolt holes"
                    valueText={`${flangeBolts}`}
                    min={3}
                    max={12}
                    step={1}
                    value={flangeBolts}
                    onChange={setFlangeBolts}
                  />
                  <SliderRow
                    id="cad-flange-bore"
                    label="Center hole size"
                    valueText={flangeBore.toFixed(2)}
                    min={0.2}
                    max={0.44}
                    step={0.02}
                    value={flangeBore}
                    onChange={setFlangeBore}
                  />
                </>
              )}
              {activeModel.parametric && modelId === 2 && (
                <>
                  <SliderRow
                    id="cad-gyro-slots"
                    label="Slots"
                    valueText={`${gyroSlots}`}
                    min={4}
                    max={12}
                    step={1}
                    value={gyroSlots}
                    onChange={setGyroSlots}
                  />
                  <SliderRow
                    id="cad-gyro-bore"
                    label="Side hole size"
                    valueText={(gyroBore * 1.15).toFixed(2)}
                    min={0.22}
                    max={0.4}
                    step={0.02}
                    value={gyroBore}
                    onChange={setGyroBore}
                  />
                </>
              )}
            </div>

            <div className="border-rule border-t pt-3.5">
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">
                Download
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={exporting}
                  onClick={() => handleExport("stl")}
                  className="border-rule bg-bg hover:border-fg cursor-pointer rounded-xs border px-3 py-1.5 font-mono text-[12.5px] font-medium transition-colors disabled:opacity-50"
                >
                  STL file
                </button>
                <button
                  type="button"
                  disabled={exporting}
                  onClick={() => handleExport("glb")}
                  className="border-rule bg-bg hover:border-fg cursor-pointer rounded-xs border px-3 py-1.5 font-mono text-[12.5px] font-medium transition-colors disabled:opacity-50"
                >
                  GLB file
                </button>
              </div>
              {exportMsg && <p className="text-muted mt-2 font-mono text-[12px]">{exportMsg}</p>}
            </div>
          </div>
        </div>
      </div>

      <div {...panel("vision")}>
        <p className="text-muted mb-5">
          Turn the building. Rift finds the walls in the image and measures the angle.
        </p>
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-[1.2fr_0.8fr]">
          <div>
            <div className="border-rule bg-code relative overflow-hidden rounded-xs border">
              <canvas
                ref={visionCanvasRef}
                width={VISION_W}
                height={VISION_H}
                className="block aspect-[4/3] w-full"
                aria-label="Output of the computer vision pipeline"
              />
              <div className="border-rule bg-bg/90 text-muted pointer-events-none absolute right-2.5 bottom-2.5 rounded-xs border px-2 py-0.5 font-mono text-[11.5px] tabular-nums backdrop-blur-xs">
                {visionError
                  ? "Error"
                  : visionMs !== null
                    ? `measured in ${visionMs} ms`
                    : "Loading image..."}
              </div>
            </div>
            {visionError && <p className="text-err mt-2 font-mono text-[12.5px]">{visionError}</p>}
          </div>

          <div className="border-rule bg-code space-y-5 rounded-xs border p-4">
            <div>
              <div className="text-faint mb-2 font-mono text-[11.5px] tracking-[0.05em] uppercase">View</div>
              <div className="flex flex-wrap gap-1.5">
                {VISION_VIEWS.map((v) => (
                  <button
                    key={v.id}
                    type="button"
                    onClick={() => setViewMode(v.id)}
                    className={`cursor-pointer rounded-xs border px-2.5 py-1 text-[12.5px] font-medium transition-colors ${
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
                label="Building angle"
                valueText={`${rotDeg}°`}
                min={0}
                max={85}
                step={1}
                value={rotDeg}
                onChange={setRotDeg}
              />
            </div>

            <dl className="border-rule grid grid-cols-2 gap-4 border-t pt-4">
              <div>
                <dt className="text-muted text-[12.5px]">Actual angle</dt>
                <dd className="text-[22px] tabular-nums">{visionStats ? `${visionStats.trueAngle}°` : "—"}</dd>
              </div>
              <div>
                <dt className="text-muted text-[12.5px]">Rift measured</dt>
                <dd className="text-signal text-[22px] tabular-nums">
                  {visionStats ? `${visionStats.estAngle.toFixed(1)}°` : "—"}
                </dd>
              </div>
            </dl>

            <p className="text-muted border-rule border-t pt-3.5 text-[12.5px] leading-[1.6]">
              Blue lines follow the walls. Green boxes mark each shape. Yellow squares mark each center.
            </p>
          </div>
        </div>
      </div>
    </div>
  );
}
