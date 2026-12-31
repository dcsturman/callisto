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
import {TargetBoard} from "components/controls/TargetBoard";
import {setEntities, setTemplates} from "state/serverSlice";
import {Ship} from "lib/entities";
import {Weapon, WeaponType} from "lib/weapon";

let container: HTMLDivElement;
let root: Root;

const turret = (...kinds: WeaponType[]): Weapon => ({mount: {Turret: 3}, guns: kinds.map((kind) => ({kind}))});

const ship = (name: string, design: string, x: number, weapons: Weapon[], offline: Ship["offline"] = []): Ship =>
  ({
    offline,
    active_weapons: weapons.map(() => true),
    current_power: 10_000,
    current_sensors: "Basic",
    name,
    design,
    weapons,
    position: [x, 0, 0],
    velocity: [0, 0, 0],
    plan: [[[0, 0, 0], 0]],
    dodge_thrust: 0,
    current_maneuver: 2,
    current_armor: 0,
    contacts: ["Us", "Them"],
    crew: {pilot: 0, gunnery: []},
  }) as unknown as Ship;

/** Draws the board for a ship of `design` carrying `ours`, against one carrying `theirs` at `metres`. */
const board = (design: string, metres: number, ours: Weapon[], theirs: Weapon[], offline?: Ship["offline"]) => {
  const us = ship("Us", design, 0, ours, offline);
  act(() => {
    store.dispatch(
      setEntities({ships: [us, ship("Them", "Hull", metres, theirs)], missiles: [], planets: [], actions: []} as never),
    );
    root.render(
      <Provider store={store}>
        <TargetBoard ship={us} />
      </Provider>,
    );
  });
};

beforeEach(() => {
  const design = {name: "Hull", displacement: 1_000, tl: 12, weapons: []};
  store.dispatch(
    setTemplates({Hull: design, Fighter: {...design, name: "Fighter", displacement: 16}} as never),
  );
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("the target board", () => {
  it("says which of our mixed turret's guns reach, and that sand is no attack", () => {
    board("Hull", 20_000_000, [turret("Beam", "Beam", "Missile"), turret("Sand", "Sand", "Sand")], []);
    const titles = [...container.querySelectorAll(".target-reach > span")].map((glyph) => glyph.getAttribute("title"));
    expect(titles).toEqual([
      "Ours: Triple Turret (Beam x2, Missile) — in reach with Missile only",
      "Ours: Triple Sand Turret — defence only",
    ]);
  });

  it("greys our mounts that have no Power, and says so", () => {
    board("Hull", 1_000_000, [turret("Beam"), turret("Pulse")], [], [{Weapon: 0}]);
    const glyphs = [...container.querySelectorAll(".target-reach > span")];
    expect(glyphs.map((glyph) => glyph.className)).toEqual(["target-reach-off", "target-reach-yes"]);
    expect(glyphs[0].getAttribute("title")).toContain("no power");
  });

  it("greys our mounts that are knocked out", () => {
    const us = {...ship("Us", "Hull", 0, [turret("Beam")]), active_weapons: [false]};
    act(() => {
      store.dispatch(
        setEntities({ships: [us, ship("Them", "Hull", 1_000_000, [])], missiles: [], planets: [], actions: []} as never),
      );
      root.render(
        <Provider store={store}>
          <TargetBoard ship={us} />
        </Provider>,
      );
    });
    const glyph = container.querySelector(".target-reach > span")!;
    expect(glyph.className).toBe("target-reach-off");
    expect(glyph.getAttribute("title")).toContain("knocked out");
  });

  it("lists each gun that can answer from there, at its DM against a hull our size", () => {
    const theirs = [turret("Beam", "Beam", "Missile"), turret("Sand", "Sand", "Sand")];
    const dms = () => [...container.querySelectorAll(".target-their-dm")].map((dm) => dm.textContent);
    // Medium: beam +4, and a smart missile +1 between equal TLs.
    board("Hull", 5_000_000, [], theirs);
    expect(dms()).toEqual(["+4", "+1"]);
    // A 16-ton craft is DM-3 to hit.
    board("Fighter", 5_000_000, [], theirs);
    expect(dms()).toEqual(["+1", "-2"]);
    // Long is past the beams.
    board("Hull", 20_000_000, [], theirs);
    expect(dms()).toEqual(["+1"]);
  });
});
