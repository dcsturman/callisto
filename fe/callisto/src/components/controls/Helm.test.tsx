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
import { setEntities, setTemplates } from "state/serverSlice";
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
  plan: [[[0, 0, 0], 0]],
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
    setEntities({ ships: [killer], missiles: [], planets: [], metadata: { name: "test", description: "", owner: "" }, filename: "", round: 1 }),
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
      "Land",
      "Stop",
      "Manual",
    ]);
    expect(stop("Navigate").getAttribute("aria-pressed")).toBe("true");
  });

  it("asks for a stop straight away when slid to Stop", () => {
    act(() => stop("Stop").click());
    expect(sent.courses).toEqual([["Killer", null, "Stop", false]]);
  });

  it("sends a manual burn in m/s^2 on Compute", () => {
    act(() => stop("Manual").click());
    expect(sent.courses).toEqual([]);
    type("Accel (G's) x", "6");
    compute();
    expect(sent.courses).toEqual([["Killer", null, { Manual: { acceleration: [6 * G, 0, 0] } }, false]]);
  });

  it("burns toward a point in space when there is no target", () => {
    act(() => stop("Toward").click());
    type("Point (km) x", "1000");
    type("Thrust (G)", "2");
    compute();
    expect(sent.courses.at(-1)).toEqual(["Killer", { Point: [1_000_000, 0, 0] }, { Toward: { thrust: 2 } }, false]);
  });

  it("turns grav-comp off for a slingshot, says what the pull does and how fast she ends", () => {
    act(() => stop("Manual").click());
    const toggle = container.querySelector<HTMLInputElement>('input[aria-label="Grav-comp"]')!;
    expect(toggle.checked).toBe(true);
    act(() => toggle.click());
    compute();
    expect(sent.courses.at(-1)).toEqual(["Killer", null, { Manual: { acceleration: [0, 0, 0] } }, true]);
    act(() => {
      store.dispatch(
        setProposedPlan({
          ship: "Killer",
          path: [[0, 0, 0]],
          end_velocity: [32_000, 0, 0],
          mode: "Intercept",
          plan: [{ GravCompOff: { acceleration: [0, 0, 0] } }] as never,
          gravity: { strongest_pull: 0.8, planned_thrust: 6, thrust: 6 },
        }),
      );
    });
    expect(container.textContent).toContain("Grav-comp off: up to 0.80 G of pull bends her path");
    expect(container.querySelector('[data-testid="end-speed"]')!.textContent).toContain("32.0 km/s at the end");
    expect(container.textContent).toContain("then drive idle, grav-comp off");
    // Orbit and Land work grav-comp out for themselves, and a stop always
    // holds against the pull, even when the switch was left off.
    act(() => stop("Orbit").click());
    expect(container.querySelector('input[aria-label="Grav-comp"]')).toBeNull();
    act(() => stop("Stop").click());
    expect(container.querySelector('input[aria-label="Grav-comp"]')).toBeNull();
    expect(sent.courses.at(-1)).toEqual(["Killer", null, "Stop", false]);
  });

  it("offers the jump shadow as a target, and asks the server for it", () => {
    const select = container.querySelector<HTMLSelectElement>('select[aria-label="Target"]')!;
    expect(Array.from(select.options).map((o) => o.text)).toContain("<Jump shadow>");
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
      setter.call(select, "<Jump shadow>");
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(select.value).toBe("<Jump shadow>");
    expect(sent.courses.at(-1)).toEqual([
      "Killer",
      "JumpShadow",
      { Navigate: { standoff: undefined, overrides: {} } },
      false,
    ]);
    expect(container.textContent).toContain("Navigate there to arrive at rest, ready to jump");
  });

  it("assigns the course it was shown", () => {
    const plan = [[[1, 0, 0], 360]] as const;
    act(() => {
      store.dispatch(setProposedPlan({ ship: "Killer", path: [[0, 0, 0]], end_velocity: [0, 0, 0], mode: "Intercept", plan: plan as never }));
    });
    const assign = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!;
    act(() => assign.click());
    expect(sent.plans).toEqual([["Killer", plan]]);
  });

  it("will not assign a course into a planet while the safeties are on", () => {
    const plan = [[[-1, 0, 0], 360]] as const;
    act(() => {
      store.dispatch(
        setProposedPlan({
          ship: "Killer",
          path: [[0, 0, 0]],
          end_velocity: [0, 0, 0],
          mode: "Intercept",
          plan: plan as never,
          gravity: { strongest_pull: 0.3, planned_thrust: 6, thrust: 6, impact: "Earth" },
        }),
      );
    });
    expect(container.querySelector("[data-testid=safeties]")?.textContent).toContain("will not fly this course into Earth");
    const assign = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!;
    expect(assign.disabled).toBe(true);
  });

  it("orbits a planet with a plan that holds every burn and fall, and assigns only that", () => {
    act(() => {
      store.dispatch(
        setEntities({
          ships: [killer],
          missiles: [],
          planets: [{ name: "Earth", position: [1e7, 0, 0], velocity: [0, 0, 0], radius: 6.371e6, mass: 5.97e24 } as never],
          metadata: { name: "test", description: "", owner: "" },
          filename: "",
          round: 1,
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
    expect(sent.courses).toEqual([["Killer", { Entity: "Earth" }, { Orbit: { altitude: undefined } }, false]]);
    // The plan that comes back is her whole way onto the orbit.
    const plan = [
      { GravCompOff: { acceleration: [0, 0, 1], seconds: 321 } },
      { GravCompOff: { acceleration: [0, 0, 0], seconds: 7472 } },
      { GravCompOff: { acceleration: [0, 0, -1], seconds: 172 } },
      { GravCompOff: { acceleration: [0, 0, 0] } },
    ];
    act(() => {
      store.dispatch(
        setProposedPlan({
          ship: "Killer",
          path: [[0, 0, 0]],
          end_velocity: [0, 0, 0],
          mode: "Intercept",
          plan: plan as never,
          on_orbit_after: 8280,
        }),
      );
    });
    // Every burn and idle stretch is shown, and nothing is added after the last.
    const lines = Array.from(container.querySelectorAll("#proposed-plan-region .plan-accel-text")).map(
      (line) => line.textContent,
    );
    expect(lines).toEqual([
      " 321s @ ( 0.00,  0.00,  1.00) grav-comp off",
      "7472s drive idle, grav-comp off",
      " 172s @ ( 0.00,  0.00, -1.00) grav-comp off",
      "then drive idle, grav-comp off",
    ]);
    expect(container.textContent).toContain("On orbit in 23 turns");
    act(() => Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!.click());
    // The plan is all that is assigned: the ship keeps no orbit order.
    expect(sent.plans).toEqual([["Killer", plan]]);
  });

  it("lands a streamlined ship on a planet with a plan that ends by setting her down", () => {
    act(() => {
      store.dispatch(
        setEntities({
          ships: [killer],
          missiles: [],
          planets: [{ name: "Earth", position: [1e7, 0, 0], velocity: [0, 0, 0], radius: 6.371e6, mass: 5.97e24 } as never],
          metadata: { name: "test", description: "", owner: "" },
          filename: "",
          round: 1,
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
    act(() => stop("Land").click());
    expect(container.textContent).toContain("Only a streamlined hull can land.");
    expect(sent.courses).toEqual([["Killer", { Entity: "Earth" }, "Land", false]]);
    act(() => {
      store.dispatch(setTemplates({ Harrier: { name: "Harrier", streamlined: true } as never }));
    });
    expect(container.textContent).not.toContain("Only a streamlined hull can land.");
    // The plan ends by setting her down: that is all a landing is.
    const plan = [[[1, 0, 0], 360], { SetDown: { body: "Earth" } }];
    act(() => {
      store.dispatch(
        setProposedPlan({ ship: "Killer", path: [[0, 0, 0]], end_velocity: [0, 0, 0], mode: "Intercept", plan: plan as never }),
      );
    });
    expect(container.textContent).toContain("then sets down on Earth");
    act(() => Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Assign")!.click());
    expect(sent.plans).toEqual([["Killer", plan]]);
  });
});
