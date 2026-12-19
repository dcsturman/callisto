import * as Sentry from "@sentry/react";
import { Event } from "components/space/Effects";
import { RoundSummary } from "components/space/RoundSummary";
import { UserList, UserContext } from "components/UserList";
import {
  ActionType,
  actionPayload,
  payloadToAction,
} from "components/controls/Actions";
import {
  SCENARIO_BUILDER_PREFIX,
  TUTORIAL_PREFIX,
} from "components/scenarios/ScenarioManager";
import {
  setSocketReady,
  setAuthenticated,
  setAiAllowed,
  setAiCrews,
  setTemplates,
  setEntities,
  setUsers,
  setScenarios,
  setAiService,
  setAuthBanner,
  setScenarioLoadErrors,
  AuthBanner,
  ScenarioLoadError,
} from "state/serverSlice";
import {
  setComputerShipName,
  setEvents,
  setRoundSummary,
  setProposedPlan,
  setShowResults,
  setScenarioDirty,
  scenarioSaved,
  renamed,
} from "state/uiSlice";
import { setEmail, setRoleShip, setFleetCommand, setSquadronCommand, setJoinedScenario, SquadronSeat } from "state/userSlice";
import { squadronShips } from "lib/squadrons";
import { AppMode, setAppMode, setLesson } from "state/tutorialSlice";
import { setActions, dropBoosts } from "state/actionsSlice";
import { store } from "state/store";
import { G } from "lib/universal";
import { Software } from "lib/software";
import {
  EntityList,
  Ship,
  Planet,
  MetaData,
  OpeningView,
} from "lib/entities";
import { ViewMode, parseRoles } from "lib/view";
import { Acceleration, Controller, defaultEntityList } from "lib/entities";
import { ShipDesignTemplates } from "lib/shipDesignTemplates";
import { CourseOrder, CourseTarget, FlightPath, OrbitOrder } from "lib/flightPath";
import { Team } from "lib/teams";
import { resetState as resetServerState } from "state/store";

export const CALLISTO_BACKEND =
  import.meta.env.VITE_CALLISTO_BACKEND || "http://localhost:30000";

// Message structures
// This message (a simple enum on the rust server side) is just a string.
const DESIGN_TEMPLATE_REQUEST = '"DesignTemplateRequest"';
const ENTITIES_REQUEST = '"EntitiesRequest"';
const UPDATE_REQUEST = "Update";
const RESET_REQUEST = '"Reset"';
const EXIT_REQUEST = '"Exit"';
const LOGOUT_REQUEST = '"Logout"';
const PING_REQUEST = '"Ping"';
const VALIDATE_SESSION_REQUEST = '"ValidateSession"';

// Send a keepalive every minute.
const KEEP_ALIVE_INTERVAL = 60000;

// Define the (global) websocket
export let socket: WebSocket;

// Result type for saveScenario(). On success the server returns the filename
// it wrote (with `.json` extension). On failure the raw error string is
// returned — the caller pattern-matches on "SCENARIO_EXISTS" or
// "NOT_OWNER:<email>" prefixes to drive the confirm/error UX.
export type SaveScenarioResult =
  | { ok: true; filename: string }
  | { ok: false; error: string };

// At most one save can be in flight per session; the dialog is modal.
let pendingSaveCallback: ((result: SaveScenarioResult) => void) | null = null;

//
// Functions managing the socket connection
//
export function startWebsocket() {
  console.log("(ServerManager.startWebsocket) Trying to establish websocket.");
  const stripped_name = CALLISTO_BACKEND.replace("https://", "").replace(
    "http://",
    "",
  );

  // Use ws:// for http:// backends (local dev), wss:// for https:// backends (production)
  const protocol = CALLISTO_BACKEND.startsWith("https://") ? "wss://" : "ws://";

  if (socket === undefined || socket.readyState === WebSocket.CLOSED) {
    store.dispatch(setSocketReady(false));
    const back_end = `${protocol}${stripped_name}`;
    console.log(
      `(ServerManager.startWebsocket) Open web socket to ${back_end}`,
    );
    socket = new WebSocket(back_end);
  } else {
    console.log("Socket already defined.  Not building it.");
  }
  socket.onopen = () => {
    console.log("(ServerManager.startWebsocket.onopen) Socket opened");
    store.dispatch(setSocketReady(true));
    // Validate session on reconnect - server will respond with AuthResponse or PleaseLogin
    socket.send(VALIDATE_SESSION_REQUEST);
  };
  socket.onclose = (event: CloseEvent) => {
    console.log("(ServerManager.startWebsocket.onclose) Socket closed");
    store.dispatch(setSocketReady(false));
    handleClose(event);
  };
  socket.onerror = (event) => {
    console.error("(ServerManager.startWebsocket.onerror) Socket error", event);
    Sentry.captureException(new Error("WebSocket error"), {
      tags: { component: "serverManager", phase: "websocket-error" },
      extra: {
        backend: CALLISTO_BACKEND,
        readyState: socket?.readyState,
      },
    });
  };
  socket.onmessage = handleMessage;
}

export function socketReady() {
  return socket.readyState === WebSocket.OPEN;
}

//
export function setUpKeepAlive() {
  // Send a keepalive every KEEP_ALIVE_INTERVAL milliseconds.
  setInterval(() => {
    if (socket.readyState === WebSocket.OPEN) {
      socket.send(PING_REQUEST);
    }
  }, KEEP_ALIVE_INTERVAL);
}

const handleClose = (event: CloseEvent) => {
  const msg =
    "(ServerManager.handleClose) Socket closed: " +
    event.code +
    " Reason: " +
    event.reason;
  if (event.wasClean) {
    console.log(msg);
  } else {
    console.error(msg);
    Sentry.captureMessage("WebSocket closed abnormally", {
      level: "error",
      tags: { component: "serverManager", phase: "websocket-close" },
      extra: {
        backend: CALLISTO_BACKEND,
        code: event.code,
        reason: event.reason,
        wasClean: event.wasClean,
      },
    });
  }
};

const handleMessage = (event: MessageEvent) => {
  let json;
  try {
    json = JSON.parse(event.data);
  } catch (err) {
    Sentry.captureException(err, {
      tags: { component: "serverManager", phase: "websocket-parse" },
      extra: { rawData: typeof event.data === "string" ? event.data.slice(0, 500) : "(non-string)" },
    });
    console.error("(ServerManager.handleMessage) Failed to parse:", event.data);
    return;
  }

  // Because these first two aren't an object (just a string)  check for it differently.
  // Response to keepalive message
  if (json === "Pong") {
    return;
  }

  if (json === "PleaseLogin") {
    store.dispatch(setAuthenticated(false));
    return;
  }

  // The remainder are all objects with keys.
  if ("AuthResponse" in json) {
    handleAuthenticated(json.AuthResponse);
    return;
  }

  if ("DesignTemplateResponse" in json) {
    const response = json.DesignTemplateResponse;
    handleTemplates(response);
    return;
  }

  if ("EntityResponse" in json) {
    const response = json.EntityResponse;
    handleEntities(response);
    return;
  }

  if ("Course" in json) {
    const response = json.Course;
    handleCourse(response);
    return;
  }

  if ("Effects" in json) {
    const response = json.Effects;
    handleEffect(response);
    return;
  }

  if ("Users" in json) {
    const response = json.Users;
    handleUsers(response);
    return;
  }

  if ("Scenarios" in json) {
    const response = json.Scenarios;
    handleScenarioList(response);
    return;
  }

  if ("ScenarioLoadErrors" in json) {
    const response: ScenarioLoadError[] = json.ScenarioLoadErrors;
    store.dispatch(setScenarioLoadErrors(response));
    return;
  }

  if ("JoinedScenario" in json) {
    handleJoinedScenario(json);
    return;
  }

  if ("AiCrews" in json) {
    store.dispatch(setAiCrews(json.AiCrews === true));
    return;
  }

  if ("LaunchMissile" in json) {
    console.error(
      "LaunchMissile currently deprecated. Should never receive this message.",
    );
  }

  if ("SimpleMsg" in json) {
    // Mostly ignore these except for debugging.  It tells us we didn't get an error.
    return;
  }

  if ("ScenarioSaved" in json) {
    const cb = pendingSaveCallback;
    pendingSaveCallback = null;
    store.dispatch(scenarioSaved());
    if (cb) cb({ ok: true, filename: json.ScenarioSaved });
    return;
  }

  if ("CaptainActionResult" in json) {
    // Result fields are also reflected on the ship via the followup
    // EntityResponse (leadership_points + leadership_rolled), so the FE
    // derives its display from there. Nothing more to do here.
    return;
  }

  if ("Error" in json) {
    // If a save is in flight, route the error through its callback so the
    // dialog can handle SCENARIO_EXISTS / NOT_OWNER specifically. Otherwise
    // fall back to the legacy alert.
    if (pendingSaveCallback) {
      const cb = pendingSaveCallback;
      pendingSaveCallback = null;
      cb({ ok: false, error: json.Error });
      return;
    }
    // Pinned auth-banner codes are routed to the Authentication splash via
    // Redux. Any other Error string keeps the legacy alert behavior.
    if (isAuthBannerError(json.Error)) {
      console.error("Received auth Error: " + json.Error);
      store.dispatch(setAuthBanner(json.Error));
      return;
    }
    // A request about a ship that has just left the scenario -- jumped out,
    // blown up -- is a race, not something the player did wrong. The console
    // disables itself; a modal demanding an OK does not belong here.
    if (/unknown ship named/i.test(json.Error)) {
      console.warn("Received Error for a ship no longer in the scenario: " + json.Error);
      return;
    }
    console.error("Received Error: " + json.Error);
    alert(json.Error);
  }

};

const AUTH_BANNER_ERRORS: readonly AuthBanner[] = [
  "NOT_AUTHORIZED",
  "ALREADY_REGISTERED",
  "REGISTRATION_FAILED",
  "AUTH_FAILED",
];

function isAuthBannerError(value: string): value is AuthBanner {
  return (AUTH_BANNER_ERRORS as readonly string[]).includes(value);
}

//
// Functions called to communicate to the server
//
export function login(code: string) {
  const payload = { Login: { code: code } };
  socket.send(JSON.stringify(payload));
}

// Registers a new player with the server. Mirrors `login` — the server hits
// Google with the auth code, validates the JWT, and replies with either an
// `AuthResponse` (then `Scenarios` + `DesignTemplateResponse`) or an `Error`
// pinned to one of NOT_AUTHORIZED / ALREADY_REGISTERED / REGISTRATION_FAILED.
export function register(code: string) {
  const payload = { Register: { code: code } };
  socket.send(JSON.stringify(payload));
}

/**
 * Flag the Scenario Builder as holding unsaved edits.
 *
 * Called by every request that changes what a save would write. The flag is
 * only read in AppMode.ScenarioBuilder, so setting it during a normal game is
 * harmless — a running game has no save to be out of date with, and joining or
 * leaving any scenario clears it again.
 */
function markScenarioDirty() {
  store.dispatch(setScenarioDirty(true));
}

export function addShip(ship: Ship) {
  const payload = {
    AddShip: {
      name: ship.name,
      position: ship.position,
      velocity: ship.velocity,
      design: ship.design,
      crew: ship.crew,
      // Omitted when the ship just uses its design's armament.  The server
      // reads an absent `weapons` as "inherit from the design", so leaving it
      // out is what keeps old behaviour for unmodified ships.
      ...(ship.weapons ? { weapons: ship.weapons } : {}),
      // Only sent when the referee started the ship dark; absent means the
      // normal running state.
      ...(ship.active_sensors === false ? { active_sensors: false } : {}),
      // Inverted relative to active_sensors: transmitting defaults off, so only
      // a ship deliberately switched on says anything.
      ...(ship.transmitting === true ? { transmitting: true } : {}),
      ...(ship.team ? { team: ship.team } : {}),
      // Absent means the people at its consoles, and no orders.
      ...(ship.controller === "AI" ? { controller: "AI" } : {}),
      ...(ship.orders ? { orders: ship.orders } : {}),
      // Absent means the design's own defaults, which for every switchable
      // feature so far means off.
      ...(ship.features_on ? { features_on: ship.features_on } : {}),
      // A craft that starts in a carrier's berth, by the carrier's name:
      // the scenario file's own marker. Absent means in space.
      ...(ship.aboard ? { aboard: ship.aboard } : {}),
      // Always said, so the builder's switch can bring a reserve back into play.
      reserve: ship.reserve === true,
    },
  };

  socket.send(JSON.stringify(payload));
  markScenarioDirty();
}

interface AddPlanetMsg {
  name: string;
  position: [number, number, number];
  color: string;
  primary: string | null;
  radius: number;
  mass: number;
  visual_effects: Planet["visual_effects"];
}

export function addPlanet(planet: Planet) {
  const payload: { AddPlanet: AddPlanetMsg } = {
    AddPlanet: {
      name: planet.name,
      position: planet.position,
      color: planet.color,
      primary: planet.primary,
      radius: planet.radius,
      mass: planet.mass,
      visual_effects: planet.visual_effects,
    },
  };

  socket.send(JSON.stringify(payload));
  markScenarioDirty();
}

/**
 * Set a ship's emissions: active sensors, and whether it is radiating on RF.
 *
 * Either may be omitted to change one without restating the other. Shutting
 * down active sensors drops the ship's sensor locks server-side -- a lock is
 * deliberate illumination, which a ship running quiet is not doing -- while its
 * existing contacts are kept.
 */
export function setShipEmissions(
  shipName: string,
  activeSensors?: boolean,
  transmitting?: boolean,
  handoffSensors?: boolean,
) {
  const payload = {
    SetShipEmissions: {
      ship_name: shipName,
      ...(activeSensors === undefined ? {} : { active_sensors: activeSensors }),
      ...(transmitting === undefined ? {} : { transmitting }),
      ...(handoffSensors === undefined
        ? {}
        : { handoff_sensors: handoffSensors }),
    },
  };
  socket.send(JSON.stringify(payload));
}

/** Set which side a ship is on. `null` makes it unaligned. */
export function setShipTeam(shipName: string, team: Team | null) {
  const payload = {
    SetShipTeam: { ship_name: shipName, ...(team == null ? {} : { team }) },
  };
  socket.send(JSON.stringify(payload));
}

/** Hand a ship to the AI service, or take it back. */
export function setShipController(shipName: string, controller: Controller) {
  socket.send(
    JSON.stringify({
      SetShipController: { ship_name: shipName, controller },
    }),
  );
}

/** Hold the rounds -- they do not advance on their own -- or let them go. */
export function holdRounds(holding: boolean) {
  socket.send(JSON.stringify({ HoldRounds: holding }));
}

/** Whose orders: the ship's own, her squadron's, or her team's fleet's. */
export type OrdersScope = "Ship" | "Squadron" | "Fleet";

/**
 * Give standing orders through `shipName`: hers, her squadron's (every ship
 * in it), or her team's fleet's (every ship on the team). An empty string
 * clears them.
 */
export function setOrders(shipName: string, orders: string, scope: OrdersScope = "Ship") {
  const trimmed = orders.trim();
  socket.send(
    JSON.stringify({
      SetOrders: {
        ship_name: shipName,
        ...(trimmed === "" ? {} : { orders: trimmed }),
        ...(scope === "Ship" ? {} : { scope }),
      },
    }),
  );
}

/**
 * Turn the flight computer's safeties off (`true`) or back on. With them off
 * it will fly a course into a planet and will not take the helm to avoid one.
 */
export function setSafeties(target: string, off: boolean) {
  socket.send(JSON.stringify({ SetPilotActions: { ship_name: target, safeties_off: off } }));
}

export function setCrewActions(
  target: string,
  dodge: number,
  assist_gunners: boolean,
) {
  const payload = {
    SetPilotActions: {
      ship_name: target,
      dodge_thrust: dodge,
      assist_gunners: assist_gunners,
    },
  };

  socket.send(JSON.stringify(payload));

  // Withdrawing a pilot action withdraws the captain's boost on it. Nothing
  // else will: boost state is local and survives server snapshots mid-turn.
  if (!assist_gunners) {
    store.dispatch(dropBoosts({ shipName: target, kinds: ["AssistGunner"] }));
  }
  if (dodge === 0) {
    store.dispatch(dropBoosts({ shipName: target, kinds: ["Evade"] }));
  }
}

/** The referee bringing a ship held in reserve into play, now. */
export function releaseReserve(name: string) {
  socket.send(JSON.stringify({ ReleaseReserve: name }));
}

/** Set, or with null clear, where the camera starts when the scenario is opened. */
export function setOpeningView(view: OpeningView | null) {
  socket.send(JSON.stringify({ SetOpeningView: view }));
  markScenarioDirty();
}

export function removeEntity(target: string) {
  // Backend variant is `Remove(String)` — wire shape is `{"Remove": "name"}`.
  socket.send(JSON.stringify({ Remove: target }));
  markScenarioDirty();
}

export function renameEntity(current: string, newName: string) {
  store.dispatch(renamed());
  socket.send(
    JSON.stringify({
      RenameEntity: { current, new_name: newName },
    }),
  );
  markScenarioDirty();
}

export async function setPlan(
  target: string,
  plan: [Acceleration, Acceleration | null],
  orbit?: OrbitOrder,
) {
  let plan_arr = [];

  // Since the Rust backend just expects null values in flight plans to be skipped
  // we have to custom build the body.
  // Convert all accelerations to m/s^2 from G's
  if (plan[1] == null) {
    plan_arr[0] = [
      [plan[0][0][0] * G, plan[0][0][1] * G, plan[0][0][2] * G],
      plan[0][1],
    ];
  } else {
    plan_arr = [
      [[plan[0][0][0] * G, plan[0][0][1] * G, plan[0][0][2] * G], plan[0][1]],
      [[plan[1][0][0] * G, plan[1][0][1] * G, plan[1][0][2] * G], plan[1][1]],
    ];
  }
  // An Orbit course carries the orbit to take up; any other plan ends one.
  const payload = { SetPlan: orbit == null ? { name: target, plan: plan_arr } : { name: target, plan: plan_arr, orbit } };

  socket.send(JSON.stringify(payload));
}

export function updateActions(actions: ActionType) {
  if (Object.entries(actions).length === 0) {
    return;
  }
  //console.group("(updateActions) Sending actions: ");
  //console.log(JSON.stringify(actions));
  //console.groupEnd();

  const payload = { ModifyActions: actionPayload(actions) };
  socket.send(JSON.stringify(payload));
}

// A player saying their orders are in. Their queued actions go up with it, so
// the referee is looking at what the player actually meant when they advance
// the round.
export function setReady(ready: boolean) {
  updateActions(store.getState().actions);
  socket.send(JSON.stringify({ SetReady: ready }));
}

// Put one of the crew on the sensors or in the engine room. Only ever sent by
// a ship carrying more than one of them -- with one there is no choice to
// record, and the server falls back to whoever is aboard.
export function setCrewOnDuty(
  shipName: string,
  duty: {sensor_operator?: number; engineer?: number}
) {
  socket.send(
    JSON.stringify({
      SetCrewOnDuty: {
        ship_name: shipName,
        sensor_operator: duty.sensor_operator,
        engineer: duty.engineer,
      },
    })
  );
}

export function nextRound() {
  // Flush any locally-held boost state to the server before ending the round.
  // Boost toggles don't round-trip on every click anymore (see
  // actionsSlice.toggleBoost), so the captain's pending list is in Redux
  // only — pin it to the server here.
  updateActions(store.getState().actions);
  const payload = UPDATE_REQUEST;
  socket.send(JSON.stringify(payload));
}

// Captain hits the "Captain Action" button. Server rolls leadership 2d6 +
// leadership − 8 immediately and replies with `CaptainActionResult`. The
// result is also stored on the captain's ship as `leadership_points` until
// end-of-turn Phase 0 consumes it.
export function captainAction(shipName: string) {
  // Pin the captain's intended boost list to the server at roll time so the
  // server has the right LeadershipCheck queued when the rolled
  // `leadership_points` is consumed at end-of-turn.
  updateActions(store.getState().actions);
  const payload = { CaptainAction: { ship_name: shipName } };
  socket.send(JSON.stringify(payload));
}

/**
 * Ask the navigation computer for a course (see `CourseOrder`). The answer
 * comes back as the proposed plan; nothing is flown until it is assigned.
 */
export function plotCourse(ship: string, target: CourseTarget | null, order: CourseOrder) {
  // A ship that jumped out or was destroyed is no longer in the scenario, and
  // the server answers a course request for it with an error. Asking at all is
  // the bug: the console has nothing left to fly.
  if (!store.getState().server.entities.ships.some((entry) => entry.name === ship)) {
    store.dispatch(setProposedPlan(null));
    console.warn(`(plotCourse) ${ship} is no longer in the scenario; no course plotted.`);
    return;
  }
  const payload = { PlotCourse: target == null ? { ship, order } : { ship, target, order } };
  console.log("(plotCourse) Sending course request: " + JSON.stringify(payload));
  socket.send(JSON.stringify(payload));
}

/** Drop the proposed course: a new round, or another ship at the helm. */
export function clearCourse() {
  store.dispatch(setProposedPlan(null));
}

/**
 * Start or stop a piece of the ship's software.
 *
 * Not an action: the rules put no combat cost on what the computer chooses to
 * run, so this takes effect at once rather than waiting for the round.
 */
export function setSoftwareRunning(
  shipName: string,
  software: Software,
  running: boolean,
) {
  socket.send(
    JSON.stringify({
      SetSoftwareRunning: { ship_name: shipName, software, running },
    }),
  );
}

/**
 * Take a station. `ships` are the further ships this connection answers
 * for -- a fleet commander's whole team -- under one Ready.
 */
export function requestRoleChoice(roles: ViewMode[], ship: string | null, ships: string[] = []) {
  const names = roles.map((r) => ViewMode[r]);
  const payload = {
    SetRole: {
      roles: names,
      ...(ship !== null ? { ship: ship } : {}),
      ...(ships.length > 0 ? { ships: ships } : {}),
    },
  };
  socket.send(JSON.stringify(payload));
  claimedShips = ships;
}

/** The ships last claimed with the server, so a change can be told. */
let claimedShips: string[] = [];

/** Every ship on `team`, in name order: what Fleet Command of it claims. */
export const teamShips = (entities: EntityList, team: string): string[] =>
  entities.ships
    .filter((ship) => ship.team === team)
    .map((ship) => ship.name)
    .sort();

/** Take Fleet Command of `team`, claiming its ships. */
export function requestFleetCommand(team: string) {
  store.dispatch(setFleetCommand(team));
  requestRoleChoice([ViewMode.FleetCommand], null, teamShips(store.getState().server.entities, team));
}

/**
 * Keep a fleet commander's claim matching their team as ships join it, leave
 * it, are destroyed or jump out: the server holds whatever list it was last
 * sent, and a ship missing from it would never be waited for.
 */
function reclaimFleet(entities: EntityList) {
  reclaimSquadron(entities);
  const team = store.getState().user.fleetTeam;
  if (team == null) {
    return;
  }
  const ships = teamShips(entities, team);
  if (ships.join("\n") !== claimedShips.join("\n")) {
    requestRoleChoice([ViewMode.FleetCommand], null, ships);
  }
}

/** Take Squadron Command of a squadron, aboard `flagship` (by default its
 *  first ship), claiming its ships. */
export function requestSquadronCommand(squadron: SquadronSeat, flagship?: string) {
  const ships = squadronShips(store.getState().server.entities.ships, squadron.team, squadron.name);
  const aboard = flagship ?? ships[0];
  if (aboard == null) {
    return;
  }
  store.dispatch(setSquadronCommand({ squadron, flagship: aboard }));
  requestRoleChoice([ViewMode.SquadronCommand], aboard, ships);
}

/**
 * Keep a squadron commander's claim matching the squadron as ships join it,
 * leave it, are destroyed or jump out. A flagship that is gone hands the
 * flag to the next ship; a squadron with no ships left leaves its
 * commander watching.
 */
function reclaimSquadron(entities: EntityList) {
  const { squadron, shipName } = store.getState().user;
  if (squadron == null) {
    return;
  }
  const ships = squadronShips(entities.ships, squadron.team, squadron.name);
  if (ships.length === 0) {
    store.dispatch(setRoleShip([[ViewMode.Observer], null]));
    requestRoleChoice([ViewMode.Observer], null);
    return;
  }
  const flagship = shipName != null && ships.includes(shipName) ? shipName : ships[0];
  if (flagship !== shipName || ships.join("\n") !== claimedShips.join("\n")) {
    requestSquadronCommand(squadron, flagship);
  }
}

/** Put `ships` in `squadron` of their team, or (`null`) take them out. */
export function setSquadron(ships: string[], squadron: string | null) {
  const payload = { SetSquadron: { ships, ...(squadron == null ? {} : { squadron }) } };
  socket.send(JSON.stringify(payload));
}

/** Rename `team`'s squadron `from` to `to`. */
export function renameSquadron(team: string | null, from: string, to: string) {
  const payload = { RenameSquadron: { ...(team == null ? {} : { team }), from, to } };
  socket.send(JSON.stringify(payload));
}

/**
 * Forget the board of the game being left. Without this the next game's
 * screen is first drawn with the last one's ships, and the victory screen
 * counts their sides as having been in the new game.
 */
function forgetBoard() {
  store.dispatch(setEntities(defaultEntityList()));
}

export function joinScenario(scenario_name: string) {
  forgetBoard();
  const payload = { JoinScenario: { scenario_name: scenario_name } };
  socket.send(JSON.stringify(payload));
  store.dispatch(setScenarioDirty(false));
}

/**
 * Start a game. `aiShips` names the ships the AI crews, as chosen on the
 * new-game screen; every other ship is crewed by people. Left out, the
 * scenario file's choice stands.
 */
export function createScenario(
  name: string,
  scenario: string,
  aiShips?: string[],
) {
  forgetBoard();
  const payload = {
    CreateScenario: { name: name, scenario: scenario, ai_ships: aiShips },
  };
  socket.send(JSON.stringify(payload));
  store.dispatch(setScenarioDirty(false));
}

// Save the current scenario to disk / GCS. The callback fires when the server
// responds with ScenarioSaved or Error. Pass force_overwrite=true to confirm
// after a SCENARIO_EXISTS rejection.
//
// `name` is the on-disk filename (the server appends `.json` if missing).
// `displayName` lands in the file's `metadata.name` and is what the picker
// renders. They're separate concerns: a `planetfun.json` file can hold a
// "Fun with a planet" display name.
export function saveScenario(
  name: string,
  displayName: string,
  description: string,
  forceOverwrite: boolean,
  callback: (result: SaveScenarioResult) => void,
) {
  if (pendingSaveCallback) {
    callback({ ok: false, error: "A save is already in progress." });
    return;
  }
  pendingSaveCallback = callback;
  const payload = {
    SaveScenario: {
      name,
      display_name: displayName,
      description,
      force_overwrite: forceOverwrite,
    },
  };
  socket.send(JSON.stringify(payload));
}

export function getEntities() {
  socket.send(ENTITIES_REQUEST);
}

export function getTemplates() {
  socket.send(DESIGN_TEMPLATE_REQUEST);
}

/**
 * Reset the scenario to the state it was loaded in.
 *
 * Pass `skipConfirm` when the caller has already asked — the Scenario Builder
 * puts up its own dialog, which can say what is actually at stake ("this
 * discards unsaved edits") rather than the generic prompt used everywhere else.
 */
export function resetServer(appMode: AppMode, skipConfirm = false) {
  if (
    skipConfirm ||
    window.confirm("Are you sure you want to reset the server?")
  ) {
    // A reset in the middle of a lesson starts the lesson again, rather than
    // losing it: the state reset below takes the tutorial's state with it.
    const lessonId = store.getState().tutorial.lessonId;
    store.dispatch(resetServerState());
    store.dispatch(setAppMode(appMode));
    if (lessonId != null) store.dispatch(setLesson(lessonId));
    socket.send(RESET_REQUEST);
  }
}

export function exit_scenario() {
  forgetBoard();
  socket.send(EXIT_REQUEST);
  store.dispatch(setScenarioDirty(false));
}

export function logout() {
  socket.send(LOGOUT_REQUEST);
}

//
// Functions to handle incoming messages that are more complex than a few lines.
//
function handleTemplates(json: object) {
  const templates = json as ShipDesignTemplates;

  // Output all the templates to the console.
  console.groupCollapsed("Received Templates: ");
  for (const v of Object.values(templates)) {
    console.log(` ${v.name}`);
  }
  console.groupEnd();
  store.dispatch(setTemplates(templates));
}

/**
 * Let go of a ship that is no longer in the scenario.
 *
 * A ship that jumps out or is destroyed takes its stations with it. Whoever
 * was flying it becomes an observer, and a referee's selection simply clears
 * back to the no-ship-selected state they started in -- rather than leaving a
 * console bound to a ship the server has never heard of, whose first course
 * request comes back as an error.
 */
function releaseDepartedShip(entities: EntityList) {
  const state = store.getState();
  // Only once we are actually in a scenario: an empty list while joining or
  // leaving one is not a ship being lost.
  if (state.user.joinedScenario == null) {
    return;
  }
  const aboard = (name: string | null) => name != null && entities.ships.some((ship) => ship.name === name);

  if (state.user.shipName != null && !aboard(state.user.shipName)) {
    console.warn(`(handleEntities) ${state.user.shipName} has left the scenario; standing down to Observer.`);
    // Locally and on the server both, the way the role dialog does it.
    store.dispatch(setRoleShip([[ViewMode.Observer], null]));
    requestRoleChoice([ViewMode.Observer], null);
  }

  if (state.ui.computerShipName != null && !aboard(state.ui.computerShipName)) {
    store.dispatch(setComputerShipName(null));
  }
}

/** The most ships and missiles, or results, written out in full to the
 *  console: enough for any ordinary scenario. */
const LOG_EVERYTHING_UP_TO = 40;

function handleEntities(json: object) {
  const entities = json as EntityList;

  // Convert all ship plans to G's from m/s^2, the craft in a carrier's
  // berths included: they come out with whatever plan they carry.
  const toG = (ship: Ship) => {
    ship.plan[0][0] = [
      ship.plan[0][0][0] / G,
      ship.plan[0][0][1] / G,
      ship.plan[0][0][2] / G,
    ];
    if (ship.plan[1] != null) {
      ship.plan[1][0] = [
        ship.plan[1][0][0] / G,
        ship.plan[1][0][1] / G,
        ship.plan[1][0][2] / G,
      ];
    }
    (ship.embarked ?? []).forEach(toG);
  };
  entities.ships.forEach(toG);

  console.groupCollapsed(
    `Received Entities: ${entities.ships.length} ships, ${entities.missiles.length} missiles, ${entities.planets.length} planets`,
  );
  // Each entity written out only for a small scenario: with two hundred ships
  // this was most of a megabyte of text on every update, kept by the console.
  if (entities.ships.length + entities.missiles.length <= LOG_EVERYTHING_UP_TO) {
    console.groupCollapsed("Ships: ");
    for (const v of entities.ships) {
      console.log(` ${JSON.stringify(v)}`);
    }
    console.groupEnd();
    console.groupCollapsed("Missiles: ");
    for (const v of entities.missiles) {
      console.log(` ${JSON.stringify(v)}`);
    }
    console.groupEnd();
    console.groupCollapsed("Planets: ");
    for (const v of entities.planets) {
      console.log(` ${JSON.stringify(v)}`);
    }
    console.groupEnd();
  }
  console.groupEnd();
  store.dispatch(setEntities(entities));
  releaseDepartedShip(entities);
  reclaimFleet(entities);
  // Boosts a captain has ticked are in Redux and on their way up, so a
  // snapshot answering an earlier request would undo them. Name every ship
  // whose captain has rolled and let the reducer hold those lists; a ship
  // whose roll has been cleared is past the round and lets its list go.
  const rolledShips = entities.ships
    .filter((ship) => ship.leadership_rolled ?? false)
    .map((ship) => ship.name);
  if (Object.hasOwn(json, "actions")) {
    const actions = (json as { actions: object[] }).actions;
    const parsed_actions = payloadToAction(actions);
    store.dispatch(
      setActions({ parsed: parsed_actions, rolledShips })
    );

    console.groupCollapsed("Received Actions: ");
    console.log(JSON.stringify(actions));
    console.groupEnd();
  } else {
    console.log(JSON.stringify(json));
    console.groupEnd();
    store.dispatch(
      setActions({ parsed: {} as ActionType, rolledShips })
    );
  }
}

function handleCourse(json: object) {
  const path = json as FlightPath;

  // Convert all accelerations in FlightPath from m/s^2 to G's
  path.plan[0][0] = [
    path.plan[0][0][0] / G,
    path.plan[0][0][1] / G,
    path.plan[0][0][2] / G,
  ];
  if (path.plan[1] != null) {
    path.plan[1][0] = [
      path.plan[1][0][0] / G,
      path.plan[1][0][1] / G,
      path.plan[1][0][2] / G,
    ];
  }

  store.dispatch(setProposedPlan(path));
}

// Ids for incoming events, so an explosion is keyed by the event it shows
// rather than its place in a list that shrinks as animations finish. Seeded
// from the clock so ids never repeat ones persisted before a reload.
let nextEventId = Date.now();

/** One round's results, as the server sends them. */
type EffectsBatch = { round: number; effects: object[]; summary?: RoundSummary };

function handleEffect(batch: EffectsBatch) {
  const json = batch.effects;
  console.groupCollapsed(`Received Effects: ${json.length}`);
  if (json.length <= LOG_EVERYTHING_UP_TO) {
    console.log("(handleEffect) Received effects: " + JSON.stringify(json));
  }
  console.groupEnd();

  // Every effect arrives the same way now: the server writes the sentence,
  // names the ships in it and carries the arithmetic separately. The client
  // used to compose engineer and leadership results itself -- inventing their
  // prefixes and even naming their category -- which left half the results
  // with ships buried in text nothing could colour or filter.
  const events: Event[] = (json as Event[]).map((event) => ({
    ...event,
    id: nextEventId++,
    round: batch.round,
  }));

  store.dispatch(setEvents(events));
  // Absent for a round where nothing was hit, and from an older server.
  store.dispatch(setRoundSummary(batch.summary ?? null));
  store.dispatch(setShowResults(true));
}

function handleUsers(json: [UserContext]) {
  const users: UserList = [];
  for (const user of json) {
    const c: UserContext = {} as UserContext;
    c.display_name = user.display_name;
    // `roles` from a current server; `role` from one a deploy behind.
    const raw = user as unknown as { roles?: unknown; role?: unknown };
    c.roles = parseRoles(raw.roles ?? raw.role);
    c.ship = user.ship;
    c.ready = user.ready ?? false;
    // The further ships a player answers for: a team's commander, or the AI
    // crewing a side. Dropped here before, so the list could not say so.
    if (user.ships != null && user.ships.length > 0) {
      c.ships = user.ships;
    }
    users.push(c);
  }
  store.dispatch(setUsers(users));
}

function handleScenarioList(json: {
  current_scenarios: [string, string][];
  templates: [string, MetaData][];
  ai_crews?: boolean;
}) {
  store.dispatch(setScenarios([json.current_scenarios, json.templates]));
  store.dispatch(setAiService(json.ai_crews === true));
}

function handleJoinedScenario(json: { JoinedScenario: string }) {
  const scenario = json["JoinedScenario"] as string;
  if (scenario) {
    store.dispatch(setJoinedScenario(scenario));
    syncAppModeForScenario(scenario);
  }
}

function syncAppModeForScenario(scenario: string) {
  if (scenario.startsWith(TUTORIAL_PREFIX)) {
    store.dispatch(setAppMode(AppMode.Tutorial));
    return;
  }

  if (scenario.startsWith(SCENARIO_BUILDER_PREFIX)) {
    store.dispatch(setAppMode(AppMode.ScenarioBuilder));
    return;
  }

  if (store.getState().tutorial.appMode !== AppMode.ScenarioBuilder) {
    store.dispatch(setAppMode(AppMode.Game));
  }
}

function handleAuthenticated(json: {
  email: string | null;
  scenario: string | null;
  roles?: string[] | null;
  role?: string | null;
  ship: string | null;
  ai_allowed?: boolean;
}): void {
  console.log(
    "(handleAuthenticated) Received Authenticated: " + JSON.stringify(json),
  );
  if (json.email != null) {
    store.dispatch(setEmail(json.email));
    store.dispatch(setAuthenticated(true));
    store.dispatch(setAiAllowed(json.ai_allowed === true));
    // Clear any prior auth-banner state once we successfully authenticate.
    store.dispatch(setAuthBanner(null));
    if (json.scenario != null) {
      store.dispatch(setJoinedScenario(json.scenario));
      syncAppModeForScenario(json.scenario);
    }
    if (json.roles != null || json.role != null) {
      const roles = parseRoles(json.roles ?? json.role);
      // The server keeps the role but not which team or squadron it
      // commands; this browser remembers that.
      const team = store.getState().user.fleetTeam;
      const squadron = store.getState().user.squadron;
      if (roles.includes(ViewMode.FleetCommand) && team != null) {
        store.dispatch(setFleetCommand(team));
      } else if (roles.includes(ViewMode.SquadronCommand) && squadron != null && json.ship != null) {
        store.dispatch(setSquadronCommand({ squadron, flagship: json.ship }));
      } else {
        store.dispatch(setRoleShip([roles, json.ship]));
      }
    }
  } else {
    store.dispatch(setAuthenticated(false));
  }
}
