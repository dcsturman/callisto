// @vitest-environment jsdom
import {afterEach, beforeEach, describe, expect, it} from "vitest";
import * as React from "react";
import {act} from "react";
import {createRoot, Root} from "react-dom/client";
import {Provider} from "react-redux";

(globalThis as unknown as {IS_REACT_ACT_ENVIRONMENT?: boolean}).IS_REACT_ACT_ENVIRONMENT = true;

// The store before the component: entering the slice ring through a slice
// leaves the store with no `actions` reducer.
import {store} from "state/store";
import {ShotOdds} from "components/controls/ShotOdds";
import {setEntities, setTemplates} from "state/serverSlice";
import {Ship} from "lib/entities";
import {Weapon} from "lib/weapon";

let container: HTMLDivElement;
let root: Root;

const ship = (name: string, x: number, weapons: Weapon[] = []): Ship =>
  ({
    name,
    design: "Hull",
    weapons,
    position: [x, 0, 0],
    velocity: [0, 0, 0],
    plan: [[[0, 0, 0], 0]],
    dodge_thrust: 0,
    current_maneuver: 2,
    active_weapons: weapons.map(() => true),
    crew: {pilot: 0, gunnery: weapons.map(() => 0)},
  }) as unknown as Ship;

/** The odds rows for `weapons` against a ship 5,000 km off, at Medium: DM and chance. */
const odds = (weapons: Weapon[]): (string | null)[][] => {
  const us = {...ship("Us", 0, weapons), contacts: ["Them"]};
  store.dispatch(
    setEntities({ships: [us, ship("Them", 5_000_000)], missiles: [], planets: [], actions: []} as never),
  );
  act(() =>
    root.render(
      <Provider store={store}>
        <ShotOdds ship={us} />
      </Provider>,
    ),
  );
  act(() => container.querySelector<HTMLButtonElement>(".odds-toggle")!.click());
  return [...container.querySelectorAll(".odds-rows li")].map((row) => [
    row.querySelector(".odds-dm")!.textContent,
    row.querySelector(".odds-chance")!.textContent,
  ]);
};

beforeEach(() => {
  store.dispatch(setTemplates({Hull: {name: "Hull", displacement: 1_000, tl: 12, weapons: []}} as never));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("shot odds", () => {
  it("counts an upgraded launcher's DM when the salvo lands, as the server does", () => {
    const rack = (...modifiers: string[]): Weapon => ({kind: "Missile", mount: "Barbette", modifiers});
    // Smart missile +1 between equal TLs, then the launcher's own DM.
    expect(odds([rack(), rack("Accurate"), rack("Inaccurate")])).toEqual([
      ["+1", "58%"],
      ["+2", "72%"],
      ["+0", "42%"],
    ]);
  });
});
