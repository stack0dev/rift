import type { ComponentType } from "react";

export function readIslandProps<P>(el: Pick<Element, "getAttribute">): P {
  return JSON.parse(el.getAttribute("data-rift-props") ?? "{}") as P;
}

type Mount = (element: Element, component: ComponentType<any>, props: Record<string, unknown>) => void;

async function domMount(): Promise<Mount> {
  const [{ createElement }, { createRoot, hydrateRoot }] = await Promise.all([import("react"), import("react-dom/client")]);
  return (element, component, props) => {
    const node = createElement(component, props);
    if (element.hasChildNodes()) hydrateRoot(element, node);
    else createRoot(element).render(node);
  };
}

const mounted = new WeakSet<Element>();

export async function hydrateRiftIslands(registry: Record<string, ComponentType<any>>,
  root: ParentNode = document, mount?: Mount) {
  const render = mount ?? await domMount();
  const selector = "[data-rift-island]";
  const elements = Array.from(root.querySelectorAll(selector));
  if ("matches" in root && (root as Element).matches(selector)) elements.unshift(root as Element);
  for (const el of elements) {
    const name = el.getAttribute("data-rift-island");
    if (!name || !Object.hasOwn(registry, name) || mounted.has(el)) continue;
    render(el, registry[name], readIslandProps(el));
    mounted.add(el);
  }
}
