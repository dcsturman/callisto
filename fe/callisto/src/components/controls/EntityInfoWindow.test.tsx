// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

import { EntityInfoWindow } from "components/controls/Controls";
import { store } from "state/store";
import { setEntities } from "state/serverSlice";
import { setRoleShip } from "state/userSlice";
import { Ship } from "lib/entities";
import { ViewMode } from "lib/view";

let container: HTMLDivElement;
let root: Root;

const ship = (name: string, team: string, contacts: string[] = []) =>
  ({
    name,
    team,
    contacts,
    design: "Star Ray Interceptor",
    position: [1000, 2000, 3000],
    velocity: [0, 0, 0],
    plan: [[[0, 0, 1], 100]],
  }) as unknown as Ship;

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  store.dispatch(setRoleShip([[], null]));
});

const show = (executorContacts: string[]) => {
  const executor = ship("HMS Executor", "Blue", executorContacts);
  const pirate = ship("Poison Pill", "Red");
  store.dispatch(
    setEntities({
      ships: [executor, pirate],
      missiles: [],
      planets: [],
      metadata: { name: "test", description: "", owner: "" },
      filename: "",
      round: 1,
    }),
  );
  store.dispatch(setRoleShip([[ViewMode.General], "HMS Executor"]));
  act(() => {
    root.render(
      <Provider store={store}>
        <EntityInfoWindow entity={pirate} />
      </Provider>,
    );
  });
  return container.textContent ?? "";
};

describe("EntityInfoWindow", () => {
  it("gives nothing away about a ship you have no contact on", () => {
    const text = show([]);
    expect(text).toContain("Poison Pill");
    expect(text).toContain("No sensor contact");
    expect(text).not.toContain("Star Ray");
    expect(text).not.toContain("Position");
    expect(text).not.toContain("Acceleration");
  });

  it("shows class and course once she is a contact", () => {
    const text = show(["Poison Pill"]);
    expect(text).toContain("Star Ray Interceptor class");
    expect(text).toContain("Position");
    expect(text).not.toContain("No sensor contact");
  });

  it("says how far she is, and closes once she is gone", () => {
    expect(show(["Poison Pill"])).toContain("Range from HMS Executor (km): 0");
    act(() => {
      store.dispatch(
        setEntities({
          ships: [ship("HMS Executor", "Blue", ["Poison Pill"])],
          missiles: [],
          planets: [],
          metadata: { name: "test", description: "", owner: "" },
          filename: "",
          round: 1,
        }),
      );
    });
    expect(container.textContent).toBe("");
  });
});
