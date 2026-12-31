// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { AddShipMsg } from "generated/AddShipMsg";

// Stub WebSocket *before* importing serverManager so that startWebsocket()
// installs its onmessage handler on our mock instance instead of a real ws.
class MockSocket {
  sent: string[] = [];
  readyState = 1; // OPEN
  onopen: ((ev: Event) => void) | null = null;
  onclose: ((ev: CloseEvent) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;
  send(data: string) {
    this.sent.push(data);
  }
  close() {
    /* noop */
  }
}

let mockSocket: MockSocket;

beforeEach(async () => {
  // Reset module registry so the module-level `socket` re-binds to our mock.
  vi.resetModules();
  mockSocket = new MockSocket();
  // A function, not an arrow: `new WebSocket()` calls it as a constructor.
  const ctor = vi.fn().mockImplementation(function () {
    return mockSocket;
  });
  // Mirror the static enum members the real WebSocket exposes — production
  // code reads `WebSocket.OPEN` and `WebSocket.CLOSED`.
  Object.assign(ctor, {
    CONNECTING: 0,
    OPEN: 1,
    CLOSING: 2,
    CLOSED: 3,
  });
  vi.stubGlobal("WebSocket", ctor);

  // Importing serverManager evaluates its top-level `socket` declaration
  // (undefined until startWebsocket is called).
  const sm = await import("lib/serverManager");
  sm.startWebsocket();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("register", () => {
  it("sends a Register payload with the supplied OAuth code", async () => {
    const sm = await import("lib/serverManager");
    sm.register("foo");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ Register: { code: "foo" } }),
    ]);
  });
});

describe("Error inbound handling", () => {
  async function fireMessage(payload: unknown) {
    expect(mockSocket.onmessage).toBeTruthy();
    mockSocket.onmessage!(
      new MessageEvent("message", { data: JSON.stringify(payload) }),
    );
  }

  it.each([
    "NOT_AUTHORIZED",
    "ALREADY_REGISTERED",
    "REGISTRATION_FAILED",
    "AUTH_FAILED",
  ] as const)(
    "routes pinned auth Error %s through setAuthBanner",
    async (code) => {
      const { store } = await import("state/store");
      await fireMessage({ Error: code });
      expect(store.getState().server.authBanner).toBe(code);
    },
  );

  // A ship that jumped out or was destroyed takes its console with it. A
  // request already in flight comes back as an error, which is a race rather
  // than anything the player did.
  it("does not alert when the error is about a ship that has left the scenario", async () => {
    const alertSpy = vi.spyOn(window, "alert").mockImplementation(() => {});
    await fireMessage({
      Error: "Cannot compute flightpath for unknown ship named 'Dragon'",
    });
    expect(alertSpy).not.toHaveBeenCalled();
  });

  it("ignores non-pinned Error strings (no banner state change)", async () => {
    const { store } = await import("state/store");
    const initialBanner = store.getState().server.authBanner;
    const alertSpy = vi.spyOn(window, "alert").mockImplementation(() => {});
    await fireMessage({ Error: "SCENARIO_EXISTS" });
    expect(store.getState().server.authBanner).toBe(initialBanner);
    expect(alertSpy).toHaveBeenCalledWith("SCENARIO_EXISTS");
  });
});

describe("ScenarioLoadErrors inbound handling", () => {
  async function fireMessage(payload: unknown) {
    expect(mockSocket.onmessage).toBeTruthy();
    mockSocket.onmessage!(
      new MessageEvent("message", { data: JSON.stringify(payload) }),
    );
  }

  it("stores the failure list in serverSlice", async () => {
    const { store } = await import("state/store");
    await fireMessage({
      ScenarioLoadErrors: [
        { filename: "Marduk Encounter.json", error: "missing design" },
        { filename: "Other.json", error: "bad json" },
      ],
    });
    const errors = store.getState().server.scenarioLoadErrors;
    expect(errors).toHaveLength(2);
    expect(errors[0].filename).toBe("Marduk Encounter.json");
    expect(errors[1].error).toBe("bad json");
  });
});

describe("scenario dirty tracking", () => {
  async function dirty() {
    const { store } = await import("state/store");
    return store.getState().ui.scenarioDirty;
  }

  it("starts clean", async () => {
    expect(await dirty()).toBe(false);
  });

  it.each([
    ["removeEntity", (sm: typeof import("lib/serverManager")) => sm.removeEntity("Flayer")],
    [
      "renameEntity",
      (sm: typeof import("lib/serverManager")) => sm.renameEntity("Flayer", "Thrasher"),
    ],
  ])("marks the scenario dirty after %s", async (_name, mutate) => {
    const sm = await import("lib/serverManager");
    mutate(sm);
    expect(await dirty()).toBe(true);
  });

  it("clears the flag when the server confirms a save", async () => {
    const sm = await import("lib/serverManager");
    sm.removeEntity("Flayer");
    expect(await dirty()).toBe(true);

    mockSocket.onmessage!(
      new MessageEvent("message", {
        data: JSON.stringify({ ScenarioSaved: "mine.json" }),
      }),
    );
    expect(await dirty()).toBe(false);
  });

  it("clears the flag on leaving the scenario", async () => {
    const sm = await import("lib/serverManager");
    sm.removeEntity("Flayer");
    expect(await dirty()).toBe(true);

    sm.exit_scenario();
    expect(await dirty()).toBe(false);
  });

  it("clears the flag when a different scenario is joined", async () => {
    const sm = await import("lib/serverManager");
    sm.removeEntity("Flayer");
    expect(await dirty()).toBe(true);

    sm.joinScenario("sol.json");
    expect(await dirty()).toBe(false);
  });
});

describe("setShipEmissions", () => {
  it("sends a request to go dark", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Harrier", false);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: { ship_name: "Harrier", active_sensors: false },
      }),
    ]);
  });

  it("sends a request to bring sensors back up", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Harrier", true);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: { ship_name: "Harrier", active_sensors: true },
      }),
    ]);
  });

  it("can go silent without restating the sensor setting", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Harrier", undefined, false);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: { ship_name: "Harrier", transmitting: false },
      }),
    ]);
  });

  it("can set both at once", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Harrier", false, false);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: {
          ship_name: "Harrier",
          active_sensors: false,
          transmitting: false,
        },
      }),
    ]);
  });
});

describe("addShip", () => {
  it("sends everything the ship builder chose", async () => {
    const sm = await import("lib/serverManager");
    const ship: AddShipMsg = {
      name: "Dragon",
      position: [1, 2, 3],
      velocity: [0, 0, 0],
      design: "Scout/Courier",
      software: [{ kind: "FireControl", level: 2 }],
      magazine: { missiles: 6, torpedoes: 0, sand: 0, ion_missiles: 6 },
    };
    sm.addShip(ship);
    expect(JSON.parse(mockSocket.sent[mockSocket.sent.length - 1])).toEqual({ AddShip: ship });
  });
});

describe("setShipTeam", () => {
  it("assigns a team", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipTeam("Harrier", "Red");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ SetShipTeam: { ship_name: "Harrier", team: "Red" } }),
    ]);
  });

  it("omits the team to make a ship unaligned", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipTeam("Harrier", null);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ SetShipTeam: { ship_name: "Harrier" } }),
    ]);
  });
});

describe("setOrders", () => {
  it("gives a squadron's orders through one of its ships", async () => {
    const sm = await import("lib/serverManager");
    sm.setOrders("Lance 1", " Fighters first. ", "Squadron");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ SetOrders: { ship_name: "Lance 1", orders: "Fighters first.", scope: "Squadron" } }),
    ]);
  });

  it("leaves the scope out for a ship's own orders, and the text out to clear them", async () => {
    const sm = await import("lib/serverManager");
    sm.setOrders("Lance 1", "  ");
    expect(mockSocket.sent).toEqual([JSON.stringify({ SetOrders: { ship_name: "Lance 1" } })]);
  });
});

describe("squadrons", () => {
  it("puts ships in a squadron", async () => {
    const sm = await import("lib/serverManager");
    sm.setSquadron(["Lance 1", "Lance 2"], "Lance");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ SetSquadron: { ships: ["Lance 1", "Lance 2"], squadron: "Lance" } }),
    ]);
  });

  it("omits the squadron to take ships out of theirs", async () => {
    const sm = await import("lib/serverManager");
    sm.setSquadron(["Lance 1"], null);
    expect(mockSocket.sent).toEqual([JSON.stringify({ SetSquadron: { ships: ["Lance 1"] } })]);
  });

  it("renames a team's squadron", async () => {
    const sm = await import("lib/serverManager");
    sm.renameSquadron("Blue", "Lance", "Spear");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ RenameSquadron: { team: "Blue", from: "Lance", to: "Spear" } }),
    ]);
  });
});

describe("sensor hand-off", () => {
  it("turns hand-off on without restating the other emissions", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Picket", undefined, undefined, true);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: { ship_name: "Picket", handoff_sensors: true },
      }),
    ]);
  });

  it("can turn it off again", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipEmissions("Picket", undefined, undefined, false);
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipEmissions: { ship_name: "Picket", handoff_sensors: false },
      }),
    ]);
  });
});

describe("plotCourse", () => {
  it("sends nothing for a ship that is no longer in the scenario", async () => {
    const sm = await import("lib/serverManager");
    const before = mockSocket.sent.length;
    sm.plotCourse("Dragon", null, "Stop");
    expect(mockSocket.sent.length).toBe(before);
  });
});

describe("a ship that leaves the scenario", () => {
  async function fireEntities(shipNames: string[]) {
    const sm = await import("lib/serverManager");
    expect(mockSocket.onmessage).toBeTruthy();
    mockSocket.onmessage!(
      new MessageEvent("message", {
        data: JSON.stringify({
          EntityResponse: {
            ships: shipNames.map((name) => ({
              name,
              position: [0, 0, 0],
              velocity: [0, 0, 0],
              plan: [[[0, 0, 0], 0]],
              design: "Scout/Courier",
              current_hull: 40,
              crew: {pilot: 0, sensors: [], engineers: [], gunnery: [], screen_gunnery: []},
            })),
            missiles: [],
            planets: [],
            actions: [],
          },
        }),
      }),
    );
    return sm;
  }

  it("stands the player down to Observer and clears the selection", async () => {
    const {store} = await import("state/store");
    const {setJoinedScenario, setRoleShip} = await import("state/userSlice");
    const {setComputerShipName} = await import("state/uiSlice");
    const {ViewMode} = await import("lib/view");

    store.dispatch(setJoinedScenario("Marduk Encounter"));
    store.dispatch(setRoleShip([[ViewMode.Pilot], "Dragon"]));
    store.dispatch(setComputerShipName("Dragon"));

    await fireEntities(["Buccaneer"]);

    expect(store.getState().user.shipName).toBeNull();
    expect(store.getState().user.roles).toEqual([ViewMode.Observer]);
    expect(store.getState().ui.computerShipName).toBeNull();
    expect(mockSocket.sent.some((msg) => msg.includes('"SetRole"') && msg.includes("Observer"))).toBe(true);
  });

  it("leaves a player alone while their ship is still there", async () => {
    const {store} = await import("state/store");
    const {setJoinedScenario, setRoleShip} = await import("state/userSlice");
    const {ViewMode} = await import("lib/view");

    store.dispatch(setJoinedScenario("Marduk Encounter"));
    store.dispatch(setRoleShip([[ViewMode.Pilot], "Dragon"]));

    await fireEntities(["Dragon", "Buccaneer"]);

    expect(store.getState().user.shipName).toBe("Dragon");
    expect(store.getState().user.roles).toEqual([ViewMode.Pilot]);
  });
});

describe("ship control and orders", () => {
  it("hands a ship to the AI", async () => {
    const sm = await import("lib/serverManager");
    sm.setShipController("Invigilator", "AI");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetShipController: { ship_name: "Invigilator", controller: "AI" },
      }),
    ]);
  });

  it("sends trimmed orders", async () => {
    const sm = await import("lib/serverManager");
    sm.setOrders("Invigilator", "  Close and board.  ");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({
        SetOrders: { ship_name: "Invigilator", orders: "Close and board." },
      }),
    ]);
  });

  it("clears orders with a blank box", async () => {
    const sm = await import("lib/serverManager");
    sm.setOrders("Invigilator", "   ");
    expect(mockSocket.sent).toEqual([
      JSON.stringify({ SetOrders: { ship_name: "Invigilator" } }),
    ]);
  });
});

describe("round results", () => {
  it("stamps every result with the round it resolved", async () => {
    const { store } = await import("state/store");
    mockSocket.onmessage!(
      new MessageEvent("message", {
        data: JSON.stringify({
          Effects: {
            round: 4,
            effects: [
              {
                kind: "Message",
                content: "%s fires at %t",
                category: "Attack",
                ship: { name: "Invigilator" },
              },
            ],
          },
        }),
      }),
    );
    const events = store.getState().ui.events ?? [];
    expect(events.length).toBeGreaterThan(0);
    expect(events.every((event) => event.round === 4)).toBe(true);
  });
});

describe("reconnecting", () => {
  it.each([
    ["stays in a game the server still has", "game-1", "game-1"],
    ["goes back to the lobby when the game has ended", null, null],
  ])("%s", async (_name, scenario, expected) => {
    const { store } = await import("state/store");
    const { setJoinedScenario } = await import("state/userSlice");
    store.dispatch(setJoinedScenario("game-1"));
    mockSocket.onmessage!(
      new MessageEvent("message", {
        data: JSON.stringify({
          AuthResponse: { email: "a@example.com", scenario, roles: ["General"], ship: null },
        }),
      }),
    );
    expect(store.getState().user.joinedScenario).toBe(expected);
  });
});

describe("a disguised ship", () => {
  const ship = (name: string, more: object = {}) => ({ name, plan: [[[0, 0, 0], 0]], ...more });
  const world = (ships: object[]) =>
    mockSocket.onmessage!({
      data: JSON.stringify({
        EntityResponse: { ships, missiles: [], planets: [], actions: [], round: 1, filename: "" },
      }),
    } as MessageEvent);

  it("keeps a player aboard as they learn her real name", async () => {
    const { store } = await import("state/store");
    const { setRoleShip, setJoinedScenario } = await import("state/userSlice");
    const { ViewMode } = await import("lib/view");
    store.dispatch(setJoinedScenario("Game"));
    world([ship("Beagle")]);
    store.dispatch(setRoleShip([[ViewMode.Pilot], "Beagle"]));
    world([ship("Executor", { disguise: { name: "Beagle", design: "Gazelle" } })]);
    expect(store.getState().user.shipName).toBe("Executor");
    expect(store.getState().user.roles).toEqual([ViewMode.Pilot]);
  });
});
