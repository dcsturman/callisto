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
import {Weapon, WeaponModifier, WeaponType} from "lib/weapon";

let container: HTMLDivElement;
let root: Root;

const ship = (name: string, x: number, more: object = {}): Ship =>
  ({
    name,
    design: "Hull",
    weapons: [],
    position: [x, 0, 0],
    velocity: [0, 0, 0],
    plan: [[[0, 0, 0], 0]],
    dodge_thrust: 0,
    current_maneuver: 2,
    current_crew: 10,
    active_weapons: [],
    crew: {pilot: 0, gunnery: []},
    ...more,
  }) as unknown as Ship;

/**
 * The odds rows for `weapons`: what is firing, its DM and its chance. The
 * target is 5,000 km off, at Medium, unless `metres` says otherwise.
 */
const odds = (
  weapons: Weapon[],
  {metres = 5_000_000, skill = 0, us = {}, them = {}}: {metres?: number; skill?: number; us?: object; them?: object} = {},
): (string | null)[][] => {
  const shooter = ship("Us", 0, {
    weapons,
    contacts: ["Them"],
    active_weapons: weapons.map(() => true),
    crew: {pilot: 0, gunnery: weapons.map(() => skill)},
    ...us,
  });
  store.dispatch(
    setEntities({ships: [shooter, ship("Them", metres, them)], missiles: [], planets: [], actions: []} as never),
  );
  act(() =>
    root.render(
      <Provider store={store}>
        <ShotOdds ship={shooter} />
      </Provider>,
    ),
  );
  act(() => container.querySelector<HTMLButtonElement>(".odds-toggle")?.click());
  return [...container.querySelectorAll(".odds-rows li")].map((row) =>
    [".odds-weapon", ".odds-dm", ".odds-chance"].map((part) => row.querySelector(part)!.textContent),
  );
};

/** A triple turret of these guns. */
const turret = (...kinds: WeaponType[]): Weapon => ({mount: {Turret: 3}, guns: kinds.map((kind) => ({kind}))});

beforeEach(() => {
  const design = {name: "Hull", displacement: 1_000, tl: 12, crew: 10, hull: 400, weapons: []};
  store.dispatch(
    setTemplates({
      Hull: design,
      Fighter: {...design, name: "Fighter", displacement: 16},
      Corvette: {...design, name: "Corvette", displacement: 1_999},
      Cruiser: {...design, name: "Cruiser", displacement: 50_000},
    } as never),
  );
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
    const rack = (...modifiers: WeaponModifier[]): Weapon => ({kind: "Missile", mount: "Barbette", modifiers});
    // Smart missile +1 between equal TLs, then the launcher's own DM.
    expect(odds([rack(), rack("Accurate"), rack("Inaccurate")]).map((row) => row.slice(1))).toEqual([
      ["+1", "58%"],
      ["+2", "72%"],
      ["+0", "42%"],
    ]);
  });

  it("weighs a mixed turret's attacking gun, not the sandcaster listed before it", () => {
    // Beam +4 and Gunner 2, as the server rolls the Lionsbane's turret.
    expect(odds([turret("Sand", "Beam", "Beam")], {skill: 2})).toEqual([
      ["Triple Turret (Sand, Beam x2): Beam", "+6", "100%"],
    ]);
  });

  it("gives each type in a mixed turret its own row and reach", () => {
    // At Long the Big Bad Wolf's beams fall short and its missiles do not.
    const rows = odds([turret("Beam", "Beam", "Missile")], {metres: 20_000_000});
    expect(rows.map(([label, , chance]) => [label, chance])).toEqual([
      ["Triple Turret (Beam x2, Missile): Beam", "out of reach"],
      ["Triple Turret (Beam x2, Missile): Missile", "58%"],
    ]);
  });

  it("takes the small craft DM off guns and salvoes alike", () => {
    // Pulse +2, Short +1, Gunner 1 and a 16-ton target -3; smart missile +1 and the same -3.
    const rows = odds([turret("Pulse", "Pulse", "Pulse"), turret("Missile", "Missile", "Missile")], {
      metres: 500_000,
      skill: 1,
      them: {design: "Fighter"},
    });
    expect(rows.map((row) => row.slice(1))).toEqual([
      ["+1", "58%"],
      ["-2", "17%"],
    ]);
  });

  it("takes the torpedo's DM against ships under 2,000 tons, bay or barbette", () => {
    const torpedoes: Weapon[] = [
      {kind: "Torpedo", mount: "Barbette"},
      {kind: "Torpedo", mount: {Bay: "Small"}},
    ];
    const dms = (design: string) => odds(torpedoes, {them: {design}}).map(([, dm]) => dm);
    expect(dms("Corvette")).toEqual(["-1", "-1"]);
    act(() => root.unmount());
    root = createRoot(container);
    expect(dms("Cruiser")).toEqual(["+1", "+1"]);
  });

  it("counts our own crew losses, on salvoes too", () => {
    // Half the crew left is DM-2, off the beam's +4 and the missile's +1.
    const rows = odds([turret("Beam", "Beam", "Beam"), turret("Missile", "Missile", "Missile")], {
      us: {current_crew: 5},
    });
    expect(rows.map(([, dm]) => dm)).toEqual(["+2", "-1"]);
  });

  it("offers no odds to a ship with nothing to attack with", () => {
    expect(odds([turret("Sand", "Sand", "Sand")])).toEqual([]);
    expect(container.textContent).toBe("");
  });
});
