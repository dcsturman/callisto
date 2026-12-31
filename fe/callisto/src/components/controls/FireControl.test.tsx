// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from "vitest";
import * as React from "react";
import { act } from "react";
import { createRoot, Root } from "react-dom/client";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// The store first, as in the app: the module graph reaches it through a cycle.
import { store } from "state/store";
import { FireControl } from "components/controls/WeaponUse";
import { setEntities, setTemplates } from "state/serverSlice";
import { setComputerShipName } from "state/uiSlice";
import { Ship } from "lib/entities";

let container: HTMLDivElement;
let root: Root;

/** Draws the gunner's button for a ship with two pulse turrets in this state. */
const button = (state: Partial<Ship>) => {
  const turret = { mount: { Turret: 1 }, kind: "Pulse" };
  const ship = {
    name: "Us",
    design: "Hull",
    position: [0, 0, 0],
    velocity: [0, 0, 0],
    plan: [],
    weapons: [turret, turret],
    active_weapons: [true, true],
    current_power: 1_000,
    current_sensors: "Basic",
    current_maneuver: 2,
    dodge_thrust: 0,
    crew: { pilot: 0, gunnery: [1, 1] },
    ...state,
  };
  act(() => {
    store.dispatch(setTemplates({ Hull: { name: "Hull", displacement: 200, maneuver: 2, jump: 0 } } as never));
    store.dispatch(setEntities({ ships: [ship], missiles: [], planets: [], actions: [] } as never));
    store.dispatch(setComputerShipName("Us"));
    root.render(
      <Provider store={store}>
        <FireControl />
      </Provider>,
    );
  });
  const found = container.querySelector(".weapon-button")!;
  return {
    count: found.querySelector(".weapon-symbol-count")!.textContent,
    out: found.classList.contains("weapon-button-out"),
    tip: found.getAttribute("data-tooltip-content"),
  };
};

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

it("counts only the turrets that work, and goes grey when none does", () => {
  expect(button({})).toMatchObject({ count: "2", out: false });
  expect(button({ offline: [{ Weapon: 0 }] })).toMatchObject({ count: "1", out: false });
  expect(button({ active_weapons: [false, true] })).toMatchObject({ count: "1", out: false });

  const mixed = button({ active_weapons: [false, true], offline: [{ Weapon: 1 }] });
  expect(mixed).toMatchObject({ count: "0", out: true });
  expect(mixed.tip).toContain("no power");

  const destroyed = button({ active_weapons: [false, false] });
  expect(destroyed).toMatchObject({ count: "0", out: true });
  expect(destroyed.tip).toContain("knocked out");
});
