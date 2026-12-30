// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

import { Event, ResultsWindow } from "components/space/Effects";
import { MessageCategory } from "lib/messages";
import { store } from "state/store";
import { resetServer, setEvents, setResultsView, setRoundSummary, showShipResults } from "state/uiSlice";

let container: HTMLDivElement;
let root: Root;

const line = (content: string, ship: string, target: string | null, category: MessageCategory): Event => ({
  kind: "Message",
  content,
  ship: { name: ship, team: "Blue" },
  target: target == null ? undefined : { name: target, team: "Red" },
  category,
});

const chips = () => [...container.querySelectorAll<HTMLButtonElement>(".result-chip")];
const chip = (text: string) => chips().find((button) => button.textContent === text);
const text = () => container.textContent ?? "";

beforeEach(() => {
  window.localStorage.setItem("results-open", "1");
  store.dispatch(resetServer());
  store.dispatch(setResultsView("details"));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => root.render(<Provider store={store}><ResultsWindow /></Provider>));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

/** The round Krait is destroyed in, by which time she is out of the ship list. */
const krait_lost = () =>
  act(() => {
    store.dispatch(
      setEvents([
        line("%s beam laser -> %t: miss.", "Claw", "Argo", "Attack"),
        line("%s missile -> %t: hit.", "Claw", "Krait", "Damage"),
        line("%s destroyed.", "Krait", null, "Destruction"),
      ])
    );
    store.dispatch(setRoundSummary({ losses: [{ ship: { name: "Krait", team: "Red" }, tons: 1000 }] }));
  });

describe("the ship selector in Results", () => {
  it("puts a ship lost this round first, and shows only her lines when chosen", () => {
    krait_lost();
    expect(chips()[0].textContent).toBe("Krait (lost)");
    act(() => chip("Krait (lost)")!.click());
    expect(text()).toContain("Krait destroyed.");
    expect(text()).not.toContain("Argo: miss");
  });

  it("forgets a lost ship in the next round, and hides nothing on her account", () => {
    krait_lost();
    act(() => {
      store.dispatch(showShipResults("Krait"));
    });
    act(() => {
      store.dispatch(setEvents([line("%s beam laser -> %t: miss.", "Claw", "Argo", "Attack")]));
      store.dispatch(setRoundSummary(null));
    });
    expect(chips().some((button) => button.textContent?.includes("Krait"))).toBe(false);
    expect(text()).toContain("Argo: miss");
  });
});
