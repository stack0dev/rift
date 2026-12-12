"use client";

import React, { useEffect, useRef, useState } from "react";
import IconPlayerPause from "@tabler/icons-react/icons/IconPlayerPause";
import IconPlayerPlay from "@tabler/icons-react/icons/IconPlayerPlay";

function createParticles() {
  return Array.from({ length: 520 }, () => ({
    angle: Math.random() * 2 * Math.PI,
    depth: Math.random(),
    size: 0.5 + Math.random() ** 3 * 1.7,
    speed: 0.1 + Math.random() * 0.25,
  }));
}

// Draw only the moving particles. The still image contains the full field of orbits.
function animate(canvas: HTMLCanvasElement, orbits: ReturnType<typeof createParticles>) {
  const context = canvas.getContext("2d");
  if (!context) return;

  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  let frame = 0;
  let last = 0;
  let visible = false;
  context.setTransform(1, 0, 0, 1, canvas.width / 2, canvas.height / 2);
  context.rotate(-0.61);
  context.fillStyle = "#ffca8c";

  const draw = (now: number) => {
    frame = requestAnimationFrame(draw);
    if (now - last < 1000 / 30) return;
    const dt = Math.min(50, now - last) / 1000;
    last = now;
    context.clearRect(-720, -720, 1440, 1440);
    for (const particle of orbits) {
      const { depth, size, speed } = particle;
      particle.angle += speed * dt;
      const t = particle.angle;
      const radius = 210 + 225 * depth + (depth + 0.13) *
        (40 * Math.sin(2 * t + 2 * depth) + 25 * Math.cos(4 * t - depth));
      const x = radius * Math.cos(t) * 1.32;
      const y = radius * Math.sin(t) * 0.52 + 32 * Math.sin(t * 2 + depth * 4) + 6 * Math.sin(5 * t + 3 * depth);
      context.globalAlpha = 0.52 + 0.45 * Math.sin(t * 9);
      context.fillRect(x, y, size, size);
    }
  };

  function update() {
    cancelAnimationFrame(frame);
    if (visible && !document.hidden && !motion.matches) frame = requestAnimationFrame(draw);
  }
  const observer = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    update();
  });
  observer.observe(canvas);
  motion.addEventListener("change", update);
  document.addEventListener("visibilitychange", update);
  return () => {
    cancelAnimationFrame(frame);
    observer.disconnect();
    motion.removeEventListener("change", update);
    document.removeEventListener("visibilitychange", update);
  };
}

export function RiftOrbit() {
  const canvas = useRef<HTMLCanvasElement>(null);
  const particles = useRef<ReturnType<typeof createParticles> | null>(null);
  const [paused, setPaused] = useState(false);

  useEffect(() => {
    if (!canvas.current || paused) return;
    particles.current ??= createParticles();
    return animate(canvas.current, particles.current);
  }, [paused]);

  return (
    <>
      <div className="orbit" aria-hidden="true">
        <img
          src="/rift-small.webp"
          srcSet="/rift-small.webp 1100w, /rift.webp 2200w"
          sizes="(max-width: 760px) 112vw, (max-width: 1550px) 66vw, 1020px"
          width="1100"
          height="840"
          alt=""
          fetchPriority="high"
        />
        <canvas ref={canvas} width={1100} height={840} />
      </div>
      <button
        className="motion-toggle"
        type="button"
        aria-label={paused ? "Play animation" : "Pause animation"}
        onClick={() => setPaused(!paused)}
      >
        {paused ? <IconPlayerPlay size={15} /> : <IconPlayerPause size={15} />}
      </button>
    </>
  );
}
