// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sent = vi.hoisted(() => ({ released: [] as string[] }));
vi.mock("lib/serverManager", () => ({
  releaseReserve: (name: string) => sent.released.push(name),
}));

import { ReservesPanel } from "components/controls/ReservesPanel";
import { store } from "state/store";
import { setEntities } from "state/serverSlice";
import { Ship } from "lib/entities";

let container: HTMLDivElement;
let root: Root;

const held = (name: string) =>
  ({ name, design: "Corsair", team: "Red", position: [1e9, 0, 0], velocity: [0, 0, 0], reserve: true }) as unknown as Ship;

const world = (reserves?: Ship[]) =>
  store.dispatch(
    setEntities({ ships: [], reserves, missiles: [], planets: [], metadata: { name: "t", description: "", owner: "" }, filename: "", round: 1 }),
  );

const render = () =>
  act(() =>
    root.render(
      <Provider store={store}>
        <ReservesPanel />
      </Provider>,
    ),
  );

beforeEach(() => {
  sent.released.length = 0;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("ReservesPanel", () => {
  it("draws nothing when nothing is held back", () => {
    world(undefined);
    render();
    expect(container.textContent).toBe("");
  });

  it("lists each reserve with where she will appear, and Release brings her into play", () => {
    world([held("Brightwater Venture"), held("Shadow")]);
    render();
    const rows = [...container.querySelectorAll(".reserves-row")];
    expect(rows.map((row) => row.querySelector(".reserves-name")?.textContent)).toEqual([
      "Brightwater Venture",
      "Shadow",
    ]);
    expect(rows[0].querySelector(".reserves-where")?.textContent).toBe("1,000,000, 0, 0 km");
    const release = [...rows[1].querySelectorAll("button")].find((button) => button.textContent === "Release")!;
    act(() => release.click());
    expect(sent.released).toEqual(["Shadow"]);
  });
});
