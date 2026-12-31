// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: the module graph reaches it through a cycle.
import "state/store";
import { BoostTarget, SensorAction, boostTargetEquals } from "components/controls/Actions";
import { boostLabel } from "components/controls/actionLabels";
import { LeadershipHeading, SalvoSelect } from "components/controls/WeaponUse";

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("how many a launch throws", () => {
  const show = (full: number | null, asked: number | null, onChoose = vi.fn()) => {
    act(() => root.render(<SalvoSelect full={full} asked={asked} mount={1} onChoose={onChoose} />));
    return onChoose;
  };

  it("shows nothing for a mount with no choice", () => {
    show(1, null);
    expect(container.innerHTML).toBe("");
    show(null, null);
    expect(container.innerHTML).toBe("");
  });

  it("says what the number is, and gives a full salvo as null", () => {
    const onChoose = show(3, 1);
    expect(container.textContent).toMatch(/^launch/);
    const select = container.querySelector("select")!;
    expect(select.value).toBe("1");
    act(() => {
      select.value = "3";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChoose).toHaveBeenCalledWith(null);
  });
});

describe("the heading over the captain's boxes", () => {
  const heading = (rolled: boolean, points: number, used: number) => {
    act(() => root.render(<LeadershipHeading rolled={rolled} points={points} used={used} />));
    return container.querySelector(".boost-column-label")!.textContent;
  };

  it("says how much Leadership is spent", () => {
    expect(heading(false, 0, 0)).toBe("Leadership");
    expect(heading(true, 0, 0)).toBe("Leadership (0/0)");
    expect(heading(true, 2, 1)).toBe("Leadership (1/2)");
    expect(heading(true, 2, 3)).toBe("Leadership (2/2)");
  });
});

describe("the captain's list of inspired tasks", () => {
  const ship = "Fair Dealing";
  const label = (boost: BoostTarget) =>
    boostLabel(
      boost,
      {
        fire: [{ target: "The Fat Robin", weapon_id: 0, called_shot_system: null }],
        sensors: [
          { action: SensorAction.JamMissiles, target: "" },
          { action: SensorAction.SensorLock, target: "The Fat Robin" },
        ],
        engineers: [null, { kind: "Repair", system: "Maneuver" }],
      },
      [],
    );

  it("names the task and its target, never the captain's own ship", () => {
    expect(label({ kind: "Fire", ship, weapon_id: 0 })).toBe("Weapon #1 firing at The Fat Robin");
    expect(label({ kind: "Sensor", ship, operator: 0 })).toBe("Jam Missiles");
    expect(label({ kind: "Sensor", ship, operator: 1 })).toBe("Lock on The Fat Robin");
    expect(label({ kind: "Detection", ship, target: "The Fat Robin" })).toBe("Search for The Fat Robin");
    expect(label({ kind: "Engineer", ship, engineer: 1 })).toBe("Repair Maneuver Drive");
    expect(label({ kind: "Evade", ship })).toBe("Evade");
  });

  it("falls back to the crew member when the order isn't known", () => {
    expect(label({ kind: "Fire", ship, weapon_id: 3 })).toBe("Weapon #4 firing");
    expect(label({ kind: "Sensor", ship, operator: 5 })).toBe("Sensor operator");
    expect(label({ kind: "Engineer", ship, engineer: 0 })).toBe("Engineer");
  });
});

describe("telling the captain's boxes apart", () => {
  it("keeps two operators, and two engineers, separate", () => {
    const sensor = (operator: number): BoostTarget => ({ kind: "Sensor", ship: "Executor", operator });
    const engineer = (index: number): BoostTarget => ({ kind: "Engineer", ship: "Executor", engineer: index });
    expect(boostTargetEquals(sensor(0), sensor(0))).toBe(true);
    expect(boostTargetEquals(sensor(0), sensor(1))).toBe(false);
    expect(boostTargetEquals(engineer(1), engineer(1))).toBe(true);
    expect(boostTargetEquals(engineer(0), engineer(1))).toBe(false);
  });
});
