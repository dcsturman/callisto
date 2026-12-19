// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sent = vi.hoisted(() => ({ courses: [] as unknown[][], plans: [] as unknown[][] }));
vi.mock("lib/serverManager", () => ({
  plotCourse: (...args: unknown[]) => sent.courses.push(args),
  setPlan: (...args: unknown[]) => sent.plans.push(args),
}));

// The store before the component: entering the slice ring through a slice
// leaves the store with no `actions` reducer.
import { store } from "state/store";
import { Helm, HELM_MODES } from "components/controls/Helm";
import { setEntities } from "state/serverSlice";
import { setProposedPlan } from "state/uiSlice";
import { Ship } from "lib/entities";
import { G } from "lib/universal";

let container: HTMLDivElement;
let root: Root;

const killer = {
  name: "Killer",
  design: "Harrier",
  team: "Blue",
  position: [0, 0, 0],
  velocity: [0, 0, 0],
  plan: [[[0, 0, 0], 0], null],
  current_hull: 40,
  current_maneuver: 6,
  dodge_thrust: 0,
  assist_gunners: false,
  current_crew: 10,
  crew: { pilot: 2, sensors: [], engineers: [], gunnery: [], leadership: 0 },
} as unknown as Ship;

beforeEach(() => {
  sent.courses.length = 0;
  sent.plans.length = 0;
  store.dispatch(setProposedPlan(null));
  store.dispatch(
    setEntities({ ships: [killer], missiles: [], planets: [], metadata: { name: "test", description: "" }, filename: "" }),
  );
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => {
    root.render(
      <Provider store={store}>
        <Helm ship={killer} />
      </Provider>,
    );
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const stop = (name: string) =>
  Array.from(container.querySelectorAll<HTMLButtonElement>(".helm-mode-stop")).find((b) => b.textContent === name)!;

function type(label: string, value: string) {
  const input = container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
  act(() => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const compute = () =>
  act(() => container.querySelector<HTMLInputElement>('input[type="submit"]')!.click());

describe("the helm", () => {
  it("is a slider with a labelled stop for each mode, Navigate first", () => {
    const slider = container.querySelector<HTMLInputElement>('input[type="range"]')!;
    expect(slider.max).toBe(String(HELM_MODES.length - 1));
    expect(Array.from(container.querySelectorAll(".helm-mode-stop")).map((b) => b.textContent)).toEqual([
      "Navigate",
      "Toward",
      "Away",
      "Orbit",
      "Stop",
      "Manual",
    ]);
    expect(stop("Navigate").getAttribute("aria-pressed")).toBe("true");
  });

  it("asks for a stop straight away when slid to Stop", () => {
    act(() => stop("Stop").click());
    expect(sent.courses).toEqual([["Killer", null, "Stop"]]);
  });

  it("sends a manual burn in m/s^2 on Compute", () => {
    act(() => stop("Manual").click());
    expect(sent.courses).toEqual([]);
    type("Accel (G's) x", "6");
    compute();
    expect(sent.courses).toEqual([["Killer", null, { Manual: { acceleration: [6 * G, 0, 0] } }]]);
  });

  it("burns toward a point in space when there is no target", () => {
    act(() => stop("Toward").click());
    type("Point (km) x", "1000");
    type("Thrust (G)", "2");
    compute();
    expect(sent.courses.at(-1)).toEqual(["Killer", { Point: [1_000_000, 0, 0] }, { Toward: { thrust: 2 } }]);
  });

  it("assigns the course it was shown", () => {
    const plan = [[[1, 0, 0], 360], null] as const;
    act(() => {
      store.dispatch(setProposedPlan({ ship: "Killer", path: [[0, 0, 0]], end_velocity: [0, 0, 0], plan: plan as never }));
    });
    const assign = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!;
    act(() => assign.click());
    expect(sent.plans).toEqual([["Killer", plan, undefined]]);
  });

  it("will not assign a course into a planet while the safeties are on", () => {
    const plan = [[[-1, 0, 0], 360], null] as const;
    act(() => {
      store.dispatch(
        setProposedPlan({
          ship: "Killer",
          path: [[0, 0, 0]],
          end_velocity: [0, 0, 0],
          plan: plan as never,
          gravity: { strongest_pull: 0.3, planned_thrust: 6, thrust: 6, impact: "Earth" },
        }),
      );
    });
    expect(container.querySelector("[data-testid=safeties]")?.textContent).toContain("will not fly this course into Earth");
    const assign = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!;
    expect(assign.disabled).toBe(true);
  });

  it("orbits a planet, and assigns the orbit with its course", () => {
    act(() => {
      store.dispatch(
        setEntities({
          ships: [killer],
          missiles: [],
          planets: [{ name: "Earth", position: [1e7, 0, 0], velocity: [0, 0, 0], radius: 6.371e6, mass: 5.97e24 } as never],
          metadata: { name: "test", description: "" },
          filename: "",
        }),
      );
    });
    act(() => {
      const select = container.querySelector<HTMLSelectElement>('select[aria-label="Target"]')!;
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
      setter.call(select, Array.from(select.options).find((o) => o.text.includes("Earth"))!.value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    sent.courses.length = 0;
    act(() => stop("Orbit").click());
    expect(sent.courses).toEqual([["Killer", { Entity: "Earth" }, { Orbit: { altitude: undefined } }]]);
    const plan = [[[1, 0, 0], 360], null] as const;
    const orbit = { body: "Earth", altitude: 637_100 };
    act(() => {
      store.dispatch(
        setProposedPlan({ ship: "Killer", path: [[0, 0, 0]], end_velocity: [0, 0, 0], plan: plan as never, orbit }),
      );
    });
    act(() => Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!.click());
    expect(sent.plans).toEqual([["Killer", plan, orbit]]);
  });
});
