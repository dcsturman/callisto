// @vitest-environment jsdom
import {ReactElement} from "react";
import {act, advance, createRoot, extend} from "@react-three/fiber";
import * as THREE from "three";
import {afterEach, beforeEach, describe, expect, test, vi} from "vitest";

import {Beam, Explosion, ShipExplosion} from "components/space/Effects";

// What <Canvas> does for the app: makes the three.js classes usable as elements.
extend(THREE as unknown as Parameters<typeof extend>[0]);

/** Enough of a renderer to run frames where there is no WebGL. */
const noRenderer = () =>
  ({
    render: () => {},
    setPixelRatio: () => {},
    setSize: () => {},
    shadowMap: {},
    xr: {addEventListener: () => {}, removeEventListener: () => {}},
  }) as unknown as THREE.WebGLRenderer;

/** Milliseconds an effect stays on screen when each frame takes `frameMs`. */
async function lifetime(effect: (cleanup: () => void) => ReactElement, frameMs: number): Promise<number> {
  const cleanup = vi.fn();
  const root = createRoot(document.createElement("canvas"));
  await root.configure({gl: noRenderer, frameloop: "never", size: {width: 100, height: 100, top: 0, left: 0}});
  await act(async () => root.render(effect(cleanup)));

  const start = performance.now();
  advance(start);
  while (cleanup.mock.calls.length === 0 && performance.now() - start < 60_000) {
    vi.advanceTimersByTime(frameMs);
    advance(performance.now());
  }
  const lasted = performance.now() - start;

  // It clears once, however many frames follow.
  advance(performance.now());
  expect(cleanup).toHaveBeenCalledTimes(1);
  await act(async () => root.unmount());
  return lasted;
}

describe("effects end by the clock, however slowly frames are drawn", () => {
  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers({toFake: ["performance"]});
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  const effects: [string, number, (cleanup: () => void) => ReactElement][] = [
    ["a ship coming apart", 2720, (cleanup) => <ShipExplosion center={[0, 0, 0]} cleanupFn={cleanup} />],
    ["a beam", 2500, (cleanup) => <Beam origin={[0, 0, 0]} end={[1e6, 0, 0]} color={[1, 0, 0]} cleanupFn={cleanup} />],
    ["a hit", 1584, (cleanup) => <Explosion center={[0, 0, 0]} color={[1, 0, 0]} cleanupFn={cleanup} />],
  ];

  test.each(effects)("%s", async (_name, expected, effect) => {
    for (const frameMs of [16, 350]) {
      const lasted = await lifetime(effect, frameMs);
      expect(lasted).toBeGreaterThanOrEqual(expected);
      // Over at the first frame drawn once its time is up.
      expect(lasted).toBeLessThan(expected + frameMs + 1);
    }
  });
});
