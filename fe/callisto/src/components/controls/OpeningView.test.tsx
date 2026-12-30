// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";
import { PerspectiveCamera } from "three";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sent = vi.hoisted(() => ({ views: [] as unknown[] }));
vi.mock("lib/serverManager", () => ({
  setOpeningView: (view: unknown) => sent.views.push(view),
}));

import { OpeningViewControl } from "components/controls/OpeningView";
import { store } from "state/store";
import { setEntities } from "state/serverSlice";
import { AppMode, setAppMode } from "state/tutorialSlice";
import { setLiveCamera, goToView } from "lib/liveCamera";
import { OpeningView } from "lib/entities";

let container: HTMLDivElement;
let root: Root;
let camera: PerspectiveCamera;

const world = (camera?: OpeningView) =>
  store.dispatch(
    setEntities({ ships: [], missiles: [], planets: [], metadata: { name: "t", description: "", owner: "", camera }, filename: "", round: 1 }),
  );

const render = () =>
  act(() =>
    root.render(
      <Provider store={store}>
        <OpeningViewControl />
      </Provider>,
    ),
  );

const button = (label: string) =>
  [...container.querySelectorAll("button")].find((b) => b.textContent === label) as HTMLButtonElement | undefined;

beforeEach(() => {
  sent.views.length = 0;
  camera = new PerspectiveCamera();
  setLiveCamera(camera);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  setLiveCamera(null);
  store.dispatch(setAppMode(AppMode.Game));
});

describe("OpeningViewControl", () => {
  it("in the builder, takes the camera's view as it is now, in metres", () => {
    store.dispatch(setAppMode(AppMode.ScenarioBuilder));
    world(undefined);
    render();
    expect(container.textContent).toContain("Opening view: not set");
    expect(button("Go")?.disabled).toBe(true);
    camera.position.set(1, 2, 3);
    act(() => button("Use Current View")!.click());
    expect(sent.views).toEqual([{ position: [1e6, 2e6, 3e6], quaternion: [0, 0, 0, 1] }]);
  });

  it("in the builder, clears a view already set", () => {
    store.dispatch(setAppMode(AppMode.ScenarioBuilder));
    world({ position: [0, 0, 0], quaternion: [0, 0, 0, 1] });
    render();
    act(() => button("Clear")!.click());
    expect(sent.views).toEqual([null]);
  });

  it("at the table, offers only Go, and only when the scenario has a view", () => {
    world(undefined);
    render();
    expect(container.textContent).toBe("");
    act(() => {
      world({ position: [4e6, 0, 0], quaternion: [0, 0, 0, 1] });
    });
    expect(button("Use Current View")).toBeUndefined();
    act(() => button("Go")!.click());
    expect(camera.position.toArray()).toEqual([4, 0, 0]);
  });

  it("goToView puts the camera at a view even if the store already holds it", () => {
    const view: OpeningView = { position: [7e6, 0, 0], quaternion: [0, 0, 0, 1] };
    goToView(view);
    camera.position.set(0, 0, 0);
    goToView(view);
    expect(camera.position.toArray()).toEqual([7, 0, 0]);
  });
});
