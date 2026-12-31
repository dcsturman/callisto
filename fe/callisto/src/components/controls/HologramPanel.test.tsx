// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as React from "react";
import { act } from "react";
import { createRoot, Root } from "react-dom/client";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const setDisguise = vi.hoisted(() => vi.fn());
vi.mock("lib/serverManager", async (original) => ({ ...(await original<object>()), setDisguise }));

// The store before the component: entering the slice ring through a slice
// leaves the store with no `actions` reducer.
import { store } from "state/store";
import { HologramPanel } from "components/controls/HologramPanel";
import { workingStealth } from "lib/hologram";
import { setTemplates } from "state/serverSlice";
import { Ship } from "lib/entities";

const templates = {
  Harrier: {
    name: "Harrier",
    displacement: 200,
    power: 260,
    stealth: "Advanced",
    weapons: [],
    features: [{ name: "Holographic hull", power: 100, default_on: false, kind: "HolographicHull" }],
  },
  Gazelle: { name: "Gazelle", displacement: 400, weapons: [], features: [] },
} as never;

const harrier = (more: Partial<Ship> = {}) =>
  ({
    name: "Executor",
    design: "Harrier",
    current_power: 260,
    current_sensors: "Basic",
    active_weapons: [],
    offline: [],
    ...more,
  }) as unknown as Ship;

let container: HTMLDivElement;
let root: Root;

const show = (ship: Ship) =>
  act(() => {
    root.render(
      <Provider store={store}>
        <HologramPanel ship={ship} />
      </Provider>,
    );
  });

/** Types into the name, or picks the class, as React sees it. */
const enter = (selector: "input" | "select", value: string) =>
  act(() => {
    const field = container.querySelector(selector)!;
    const prototype = selector === "input" ? HTMLInputElement.prototype : HTMLSelectElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(selector === "input" ? "input" : "change", { bubbles: true }));
  });

const button = (label: string) =>
  Array.from(container.querySelectorAll("button")).find((other) => other.textContent === label)!;

beforeEach(() => {
  setDisguise.mockClear();
  store.dispatch(setTemplates(templates));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("HologramPanel", () => {
  it("is only for a ship with a holographic hull", () => {
    show(harrier({ design: "Gazelle" }));
    expect(container.textContent).toBe("");
  });

  it("is hidden while the hologram is switched off", () => {
    show(harrier({ offline: [{ Feature: 0 }] }));
    expect(container.textContent).toBe("");
  });

  it("sends the name and class once both are picked", () => {
    show(harrier());
    expect(button("Set").disabled).toBe(true);
    enter("input", " Beagle ");
    expect(button("Set").disabled).toBe(true);
    enter("select", "Gazelle");
    act(() => button("Set").click());
    expect(setDisguise).toHaveBeenCalledWith("Executor", { name: "Beagle", design: "Gazelle" });
  });

  it("says what others see, and clears it", () => {
    const disguise = { name: "Beagle", design: "Gazelle" };
    show(harrier({ disguise }));
    expect(container.textContent).toContain("Others see Beagle (Gazelle)");
    show(harrier({ disguise, current_power: 20 }));
    expect(container.textContent).toContain("short of Power");
    act(() => button("Clear").click());
    expect(setDisguise).toHaveBeenCalledWith("Executor", null);
  });
});

describe("workingStealth", () => {
  it("is none while the hologram runs", () => {
    expect(workingStealth(harrier(), templates)).toBeUndefined();
    expect(workingStealth(harrier({ offline: [{ Feature: 0 }] }), templates)).toBe("Advanced");
  });
});
