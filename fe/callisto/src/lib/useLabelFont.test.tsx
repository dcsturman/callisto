// @vitest-environment jsdom
import { it, expect, vi } from "vitest";
import * as React from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const loader = vi.hoisted(() => ({ finish: null as ((font: unknown) => void) | null }));
vi.mock("three/examples/jsm/loaders/FontLoader", () => ({
  FontLoader: class {
    load(_url: string, onLoad: (font: unknown) => void) {
      loader.finish = onLoad;
    }
  },
}));

import { useLabelFont } from "lib/useLabelFont";

const Label = () => <p>{useLabelFont() == null ? "waiting" : "drawn"}</p>;

it("draws a label again when the font arrives after it", () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  act(() => root.render(<Label />));
  expect(container.textContent).toBe("waiting");
  act(() => loader.finish?.({}));
  expect(container.textContent).toBe("drawn");
  act(() => root.unmount());
});
