// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import { act } from "react";
import { Provider } from "react-redux";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sent = vi.hoisted(() => ({
  adds: [] as { name: string; position: number[]; design: string; aboard?: string; reserve?: boolean; crew?: Crew; controller?: string; software?: Software[] }[],
  squadrons: [] as [string[], string | null][],
}));
vi.mock("lib/serverManager", () => ({
  addShip: (ship: (typeof sent.adds)[number]) => sent.adds.push(ship),
  setSquadron: (ships: string[], squadron: string | null) => sent.squadrons.push([ships, squadron]),
  setOrders: () => {},
  setShipController: () => {},
}));

import { AddShip } from "components/controls/AddShip";
import { store } from "state/store";
import { setSquadrons } from "state/uiSlice";
import { setAiCrews, setEntities, setTemplates } from "state/serverSlice";
import { Ship } from "lib/entities";
import { ShipDesignTemplates } from "lib/shipDesignTemplates";
import * as carriers from "lib/carriers";
import type { Software } from "lib/software";
import type { Crew } from "components/controls/CrewBuilder";

let container: HTMLDivElement;
let root: Root;

const fighter = {
  name: "Light Fighter",
  displacement: 10,
  hull: 4,
  armor: 2,
  maneuver: 6,
  jump: 0,
  power: 15,
  fuel: 1,
  crew: 1,
  sensors: "Improved",
  stealth: null,
  countermeasures: null,
  computer: 5,
  weapons: [{ kind: "Pulse", mount: "FixedMount" }],
  tl: 12,
};

const lanceShip = (name: string) =>
  ({ name, squadron: "Lance", design: "Light Fighter", position: [0, 0, 0], velocity: [0, 0, 0] }) as unknown as Ship;

beforeEach(() => {
  sent.adds.length = 0;
  sent.squadrons.length = 0;
  // Squadrons are off by default; these tests use them.
  store.dispatch(setSquadrons(true));
  store.dispatch(setAiCrews(false));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  store.dispatch(setTemplates({ "Light Fighter": fighter } as unknown as ShipDesignTemplates));
  store.dispatch(
    setEntities({ ships: [], missiles: [], planets: [], metadata: { name: "test", description: "", owner: "" }, filename: "", round: 1 }),
  );
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const render = () =>
  act(() => {
    root.render(
      <Provider store={store}>
        <AddShip />
      </Provider>,
    );
  });

const setValue = (element: HTMLInputElement, value: string) =>
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(element, value);
    element.dispatchEvent(new Event("input", { bubbles: true }));
  });

const input = (selector: string) => container.querySelector(selector) as HTMLInputElement;

const fill = (count: string, squadron: string) => {
  act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
  setValue(input('input[name="name"]'), "Lance");
  setValue(input('input[name="xpos"]'), "1000");
  setValue(input('input[aria-label="How many to add"]'), count);
  setValue(input('input[aria-label="Squadron for the new ships"]'), squadron);
  setValue(input('input[aria-label="Spacing in km"]'), "100");
};

const submit = () =>
  act(() => (container.querySelector("form#add-ship") as HTMLFormElement).requestSubmit());

describe("AddShip, several at once", () => {
  it("adds N of the design in rows, named in turn, and puts them in a squadron", () => {
    render();
    fill("6", "Lance");
    expect((container.querySelector('input[type="submit"]') as HTMLInputElement).value).toBe("Add 6");
    submit();
    expect(sent.adds.map((ship) => ship.name)).toEqual([
      "Lance 01",
      "Lance 02",
      "Lance 03",
      "Lance 04",
      "Lance 05",
      "Lance 06",
    ]);
    expect(sent.adds.every((ship) => ship.design === "Light Fighter")).toBe(true);
    // Five abreast 100 km apart around x = 1,000 km, then a second row.
    expect(sent.adds[0].position).toEqual([950_000, -200_000, 0]);
    expect(sent.adds[5].position).toEqual([1_050_000, 0, 0]);
    expect(sent.squadrons).toEqual([[sent.adds.map((ship) => ship.name), "Lance"]]);
  });

  it("refuses a batch that would overfill the squadron", () => {
    store.dispatch(
      setEntities({
        ships: Array.from({ length: 18 }, (_, i) => lanceShip(`Old ${i}`)),
        missiles: [],
        planets: [],
        metadata: { name: "test", description: "", owner: "" },
        filename: "",
        round: 1,
      }),
    );
    render();
    fill("3", "Lance");
    submit();
    expect(sent.adds).toEqual([]);
    expect(sent.squadrons).toEqual([]);
    expect(container.textContent).toContain("A squadron holds at most 20 ships; Lance would have 21.");
  });
});

describe("AddShip, aboard a carrier", () => {
  const carrierDesign = {
    ...fighter,
    name: "Strike Carrier",
    displacement: 75_000,
    features: [{ name: "Docking space (10 t) x80", kind: { DockingSpace: { craft_tons: 10, count: 80 } } }],
  };
  const sirocco = {
    name: "Sirocco",
    design: "Strike Carrier",
    team: "Blue",
    position: [0, 0, 0],
    velocity: [0, 0, 0],
    flight_deck: { berths: 80, berths_free: 5, launch_per_round: 10, recover_per_round: 10, tube_tons: 100, deck_tons: 100 },
  } as unknown as Ship;

  beforeEach(() => {
    store.dispatch(
      setTemplates({ "Light Fighter": fighter, "Strike Carrier": carrierDesign } as unknown as ShipDesignTemplates),
    );
    store.dispatch(
      setEntities({ ships: [sirocco], missiles: [], planets: [], metadata: { name: "test", description: "", owner: "" }, filename: "", round: 1 }),
    );
  });

  // The batch fields are only there past a count of one, so this fills just
  // the name and the count.
  const fillOne = (count: string) => {
    act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
    setValue(input('input[name="name"]'), "Gale");
    setValue(input('input[aria-label="How many to add"]'), count);
  };

  const chooseAboard = (carrier: string) =>
    act(() => {
      const select = container.querySelector('select[aria-label="Carrier to start aboard"]') as HTMLSelectElement;
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(select, carrier);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });

  it("offers a carrier with a berth that takes the design, and sends the choice as `aboard`", () => {
    render();
    fillOne("1");
    const options = [...container.querySelectorAll('select[aria-label="Carrier to start aboard"] option')].map((o) => o.textContent);
    expect(options).toEqual(["In space", "Sirocco (5 berths free)"]);
    chooseAboard("Sirocco");
    submit();
    expect(sent.adds).toHaveLength(1);
    expect(sent.adds[0].aboard).toBe("Sirocco");
  });

  it("sends nothing about berths for a ship in space", () => {
    render();
    fillOne("1");
    submit();
    expect(sent.adds[0].aboard).toBeUndefined();
  });

  it("refuses a batch bigger than the berths free", () => {
    render();
    fillOne("6");
    chooseAboard("Sirocco");
    submit();
    expect(sent.adds).toEqual([]);
    expect(container.textContent).toContain("Sirocco has 5 berths free; 6 would not fit.");
  });

  it("describes the carrier's facilities in the design's summary", () => {
    const { describeFacilities } = carriers;
    expect(describeFacilities(carrierDesign as unknown as ShipDesignTemplates[string])).toBe("80 docking spaces (10 t)");
  });
});

describe("AddShip, held in reserve", () => {
  const reserveSwitch = () =>
    [...container.querySelectorAll("label.emissions-toggle")]
      .find((label) => label.textContent?.includes("Hold in reserve"))
      ?.querySelector("input") as HTMLInputElement;

  it("sends a new ship as a reserve when the switch is on, and in play when it is off", () => {
    render();
    act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
    setValue(input('input[name="name"]'), "Lurker");
    submit();
    expect(sent.adds[0].reserve).toBe(false);

    setValue(input('input[name="name"]'), "Lurker");
    act(() => reserveSwitch().click());
    submit();
    expect(sent.adds[1]).toMatchObject({ name: "Lurker", reserve: true });
  });

  it("loads a reserve into the form by her name, switch on, so she can be edited", () => {
    store.dispatch(
      setEntities({
        ships: [],
        reserves: [{ ...lanceShip("Lurker"), position: [5e6, 0, 0], reserve: true }],
        missiles: [],
        planets: [],
        metadata: { name: "test", description: "", owner: "" },
        filename: "",
        round: 1,
      }),
    );
    render();
    act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
    setValue(input('input[name="name"]'), "Lurker");
    expect(reserveSwitch().checked).toBe(true);
    expect(input('input[name="xpos"]').value).toBe("5000");
    submit();
    expect(sent.adds[0]).toMatchObject({ name: "Lurker", reserve: true });
  });
});

describe("AddShip, settings changed while the form is filled in", () => {
  it("puts nobody in a squadron once squadrons are switched off", () => {
    render();
    fill("2", "Lance");
    act(() => {
      store.dispatch(setSquadrons(false));
    });
    submit();
    expect(sent.adds).toHaveLength(2);
    expect(sent.squadrons).toEqual([]);
  });

  it("gives the AI no ship once AI crews are off", () => {
    store.dispatch(setAiCrews(true));
    render();
    act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
    setValue(input('input[name="name"]'), "Drone");
    const ai = [...container.querySelectorAll("form#add-ship label")]
      .find((label) => /\bAI\b/.test(label.textContent ?? "") && label.querySelector('input[type="checkbox"]'))
      ?.querySelector("input") as HTMLInputElement;
    act(() => ai.click());
    expect(ai.checked).toBe(true);
    act(() => {
      store.dispatch(setAiCrews(false));
    });
    submit();
    expect(sent.adds[0].name).toBe("Drone");
    expect(sent.adds[0].controller).toBeUndefined();
  });
});

describe("AddShip, the crew panel", () => {
  const crew = { pilot: 3, leadership: 2, sensors: [1], engineers: [], gunnery: [2] };
  const named = { ...fighter, name: "Executor", crew_skills: crew };
  const open = () => act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
  const choose = (design: string) => {
    const select = [...container.querySelectorAll("form#add-ship select")].find((candidate) =>
      [...(candidate as HTMLSelectElement).options].some((option) => option.value === design),
    ) as HTMLSelectElement;
    act(() => {
      select.value = design;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };

  it("shows the crew a design brings, and an edit keeps the rest of them", () => {
    store.dispatch(
      setTemplates({ "Light Fighter": fighter, Executor: named } as unknown as ShipDesignTemplates),
    );
    render();
    open();
    choose("Executor");
    expect(input('input[name="pilot"]').value).toBe("3");
    expect(input('input[name="leadership"]').value).toBe("2");
    setValue(input('input[name="pilot"]'), "4");
    submit();
    expect(sent.adds[0].crew).toMatchObject({ pilot: 4, leadership: 2, sensors: [1] });
  });

  it("gives a one-seat craft's gunnery to the pilot, with no gunner boxes", () => {
    store.dispatch(
      setTemplates({ "Light Fighter": fighter, Executor: named } as unknown as ShipDesignTemplates),
    );
    render();
    open();
    choose("Executor");
    expect(input('input[name="pilot_gunnery"]').value).toBe("2");
    expect(input('input[name="hardpoint-gunnery-0"]')).toBeNull();
    expect(input('input[name="hardpoint-bulk-gunnery"]')).toBeNull();
    setValue(input('input[name="pilot_gunnery"]'), "3");
    submit();
    expect(sent.adds[0].crew).toMatchObject({ pilot: 3, pilot_gunnery: 3, gunnery: [] });
  });

  it("carries the skill over when a refit adds a gunner or takes them away", () => {
    store.dispatch(
      setTemplates({ "Light Fighter": fighter, Executor: named } as unknown as ShipDesignTemplates),
    );
    render();
    open();
    choose("Executor");
    const mount = () => container.querySelector('select[name="hardpoint-mount-0"]') as HTMLSelectElement;
    const pick = (label: string) =>
      act(() => {
        mount().value = [...mount().options].find((option) => option.text === label)!.value;
        mount().dispatchEvent(new Event("change", { bubbles: true }));
      });
    pick("Barbette");
    expect(input('input[name="hardpoint-gunnery-0"]').value).toBe("2");
    setValue(input('input[name="hardpoint-gunnery-0"]'), "3");
    pick("Fixed Mount");
    expect(input('input[name="hardpoint-gunnery-0"]')).toBeNull();
    expect(input('input[name="pilot_gunnery"]').value).toBe("3");
    submit();
    expect(sent.adds[0].crew).toMatchObject({ pilot_gunnery: 3, gunnery: [] });
  });

  it("keeps the gunner boxes on a craft with a seat for a gunner", () => {
    store.dispatch(
      setTemplates({ "Light Fighter": fighter, Pair: { ...named, name: "Pair", crew: 2 } } as unknown as ShipDesignTemplates),
    );
    render();
    open();
    choose("Pair");
    expect(input('input[name="hardpoint-gunnery-0"]').value).toBe("2");
    submit();
    expect(sent.adds[0].crew).toMatchObject({ gunnery: [2] });
  });

  it("shows a reserve's own crew, and an edit keeps the rest of them", () => {
    store.dispatch(
      setEntities({
        ships: [],
        reserves: [{ ...lanceShip("Lurker"), crew, reserve: true }],
        missiles: [],
        planets: [],
        metadata: { name: "test", description: "", owner: "" },
        filename: "",
        round: 1,
      }),
    );
    render();
    open();
    setValue(input('input[name="name"]'), "Lurker");
    expect(input('input[name="pilot"]').value).toBe("3");
    setValue(input('input[name="pilot"]'), "4");
    submit();
    expect(sent.adds[0].crew).toMatchObject({ pilot: 4, leadership: 2, sensors: [1] });
  });

  it("keeps an edited crew when the new ship is renamed", () => {
    render();
    open();
    setValue(input('input[name="pilot"]'), "4");
    setValue(input('input[name="name"]'), "Newcomer");
    submit();
    expect(sent.adds[0]).toMatchObject({ name: "Newcomer", crew: { pilot: 4 } });
  });
});

describe("AddShip, the computer's software", () => {
  const library: Software = { kind: "Library", level: 0 };
  const evade: Software = { kind: "Evade", level: 1 };
  const intellect: Software = { kind: "Intellect", level: 0 };

  /** Open the form on a ship called Gale, who is already placed with `software` if any is given. */
  const openOn = (software?: Software[]) => {
    store.dispatch(
      setTemplates({
        "Light Fighter": { ...fighter, software: [library, evade] },
        Scout: { ...fighter, name: "Scout", software: [intellect] },
      } as unknown as ShipDesignTemplates),
    );
    store.dispatch(
      setEntities({
        ships: software ? [{ ...lanceShip("Gale"), software }] : [],
        missiles: [],
        planets: [],
        metadata: { name: "test", description: "", owner: "" },
        filename: "",
        round: 1,
      }),
    );
    render();
    act(() => (container.querySelector(".accordion-header") as HTMLElement).click());
    setValue(input('input[name="name"]'), "Gale");
  };
  const removers = () => [...container.querySelectorAll<HTMLButtonElement>(".software-remove")];
  const choose = (selector: (select: HTMLSelectElement) => boolean, value: string) => {
    const select = [...container.querySelectorAll<HTMLSelectElement>("form#add-ship select")].find(selector)!;
    act(() => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };

  it("leaves a new ship to inherit her design's, unless it is changed", () => {
    openOn();
    submit();
    expect(sent.adds[0].software).toBeUndefined();

    setValue(input('input[name="name"]'), "Gust");
    act(() => removers()[1].click());
    submit();
    expect(sent.adds[1].software).toEqual([library]);
  });

  it("gives a placed ship the design's software back", () => {
    openOn([library]);
    choose((select) => [...select.options].some((option) => option.value === "Evade"), "Evade");
    const add = container.querySelector<HTMLButtonElement>(".software-add button")!;
    act(() => add.click());
    submit();
    expect(sent.adds[0].software).toEqual([library, evade]);
  });

  it("gives a placed ship the software of the design she is changed to", () => {
    openOn([library, evade]);
    choose((select) => [...select.options].some((option) => option.value === "Scout"), "Scout");
    submit();
    expect(sent.adds[0]).toMatchObject({ design: "Scout", software: [intellect] });
  });

  // The server reads an empty list as one not stated, and fills in the design's.
  it("does not let the last program go", () => {
    openOn();
    act(() => removers()[1].click());
    expect(removers()).toHaveLength(1);
    expect(removers()[0].disabled).toBe(true);
  });
});
