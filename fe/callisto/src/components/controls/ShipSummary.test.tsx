// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

import { ShipSummary } from "components/controls/ShipSummary";
import { store } from "state/store";
import { setEntities } from "state/serverSlice";
import { setRoleShip } from "state/userSlice";
import { setComputerShipName, setEntityToShow, setListAllies, setListEnemies } from "state/uiSlice";
import { Ship } from "lib/entities";
import { ViewMode } from "lib/view";
import { SCALE } from "lib/universal";

let container: HTMLDivElement;
let root: Root;

const ship = (name: string, team: string | null, x: number, more = {}) =>
  ({
    name,
    team,
    design: "Buccaneer",
    position: [x, 0, 0],
    velocity: [0, 0, 0],
    plan: [[[0, 0, 0], 100]],
    current_hull: 10,
    ...more,
  }) as unknown as Ship;

const names = () =>
  [...container.querySelectorAll(".ship-summary-row:not(.ship-summary-header) .ship-summary-label")].map(
    (label) => label.textContent,
  );
const box = (index: number) => container.querySelectorAll<HTMLInputElement>(".ship-summary-filter input")[index];

const render = (own: string | null) => {
  store.dispatch(setRoleShip([[ViewMode.General], own]));
  act(() =>
    root.render(
      <Provider store={store}>
        <ShipSummary />
      </Provider>,
    ),
  );
};

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  store.dispatch(setComputerShipName(null));
  store.dispatch(
    setEntities({
      ships: [
        ship("Dauntless", "Blue", 0, { contacts: ["Talon"] }),
        ship("Drifter", null, 3_000_000),
        ship("Intrepid", "Blue", 1_000_000),
        ship("Talon", "Red", 2_000_000, { velocity: [-1000, 0, 0], goal: "hold", post: [900_000_000, 0, 0] }),
      ],
      missiles: [],
      planets: [],
      metadata: { name: "test", description: "", owner: "" },
      filename: "",
      round: 1,
    }),
  );
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  store.dispatch(setRoleShip([[], null]));
  store.dispatch(setListAllies(true));
  store.dispatch(setListEnemies(true));
  store.dispatch(setEntityToShow(null));
});

describe("ShipSummary", () => {
  it("lists allies, enemies or both, with both to start", () => {
    render("Dauntless");
    expect(names()).toEqual(["Dauntless", "Drifter", "Intrepid", "Talon"]);
    act(() => box(0).click());
    expect(names()).toEqual(["Drifter", "Talon"]);
    act(() => box(1).click());
    expect(names()).toEqual([]);
    expect(container.textContent).toContain("No ships to show");
    act(() => box(0).click());
    expect(names()).toEqual(["Dauntless", "Intrepid"]);
  });

  it("judges sides from the ship a referee has open", () => {
    store.dispatch(setComputerShipName("Talon"));
    store.dispatch(setListEnemies(false));
    render(null);
    expect(names()).toEqual(["Talon"]);
  });

  it("shows every ship, and offers no choice, with no side to look from", () => {
    store.dispatch(setListEnemies(false));
    render(null);
    expect(names()).toHaveLength(4);
    expect(box(0).disabled).toBe(true);
  });

  it("marks a closing range and a ship away from her post", () => {
    render("Dauntless");
    const row = [...container.querySelectorAll(".ship-summary-row")].find((r) => r.textContent?.includes("Talon"));
    expect(row?.querySelector(".ship-summary-range")?.textContent).toBe("2,000\u25BE");
    expect(row?.querySelector(".ship-summary-post")?.textContent).toBe("\u25C7");
  });

  it("opens the details of the ship pointed at", () => {
    render("Dauntless");
    const label = [...container.querySelectorAll(".ship-summary-label")].find((l) => l.textContent === "Talon");
    act(() => {
      label?.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    expect(store.getState().ui.entityToShow?.name).toBe("Talon");
    act(() => {
      label?.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: document.body }));
    });
    expect(store.getState().ui.entityToShow).toBeNull();
  });

  it("goes to the ship double-clicked", () => {
    render("Dauntless");
    const label = [...container.querySelectorAll(".ship-summary-label")].find((l) => l.textContent === "Talon");
    act(() => {
      label?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    const [x, y, z] = store.getState().ui.cameraPos;
    // The camera stops 40 scene units short of her.
    expect(Math.hypot(x - 2_000_000 * SCALE, y, z)).toBeCloseTo(40);
  });
});
