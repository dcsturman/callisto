// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

import { RoleChooser } from "components/Role";
import { store } from "state/store";
import { setRoleShip } from "state/userSlice";
import { setEntities, setTemplates } from "state/serverSlice";
import { ViewMode } from "lib/view";
import { Ship } from "lib/entities";
import { ShipDesignTemplates } from "lib/shipDesignTemplates";

let container: HTMLDivElement;
let root: Root;

const ship = (name: string, design: string) => ({ name, design }) as unknown as Ship;

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  store.dispatch(
    setTemplates({
      Harrier: { name: "Harrier", features: [{ name: "Holographic controls", kind: "HolographicControls" }] },
      Decoy: { name: "Decoy", features: [{ name: "Holographic hull", power: 100, kind: "HolographicHull" }] },
      "Free Trader": { name: "Free Trader" },
    } as unknown as ShipDesignTemplates),
  );
  store.dispatch(
    setEntities({
      ships: [ship("Hawk", "Harrier"), ship("Mirage", "Decoy"), ship("Beowulf", "Free Trader")],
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
});

const note = (role: ViewMode, shipName: string | null): string | null => {
  act(() => {
    store.dispatch(setRoleShip([[role], shipName]));
  });
  act(() => {
    root.render(
      <Provider store={store}>
        <RoleChooser />
      </Provider>,
    );
  });
  return container.querySelector(".role-note")?.textContent ?? null;
};

describe("the holographic controls note", () => {
  it("shows to a player at a station of a ship that has them", () => {
    expect(note(ViewMode.Gunner, "Hawk")).toContain("change role without losing a round");
  });

  it("does not show on a ship without them, holographic hull or not", () => {
    expect(note(ViewMode.Gunner, "Beowulf")).toBeNull();
    expect(note(ViewMode.Gunner, "Mirage")).toBeNull();
  });

  it("does not show to an observer or the GM", () => {
    expect(note(ViewMode.Observer, "Hawk")).toBeNull();
    expect(note(ViewMode.General, null)).toBeNull();
  });
});
