import * as React from "react";
import { ORDERS_ENABLED } from "lib/orders";
import { useState, useRef, useEffect, useMemo, useCallback } from "react";
import { CrewBuilder, Crew, createCrew } from "components/controls/CrewBuilder";
import { POSITION_SCALE } from "lib/universal";
import {
  ShipDesignTemplate,
  ShipDesignTemplates,
  ArmamentLine,
  armament,
  formatMcr,
  shipWeapons,
} from "lib/shipDesignTemplates";
import {hullPointsOptions} from "lib/crewStrength";
import {
  Gun,
  Weapon,
  batteryLimit,
  canBeBattery,
  weaponKinds,
  weaponToString,
  mountToString,
  WEAPON_MODIFIERS,
  WeaponModifier,
  WeaponType,
} from "lib/weapon";
import {
  DEFAULT_GUNNERY,
  MOUNT_OPTIONS,
  weaponKindsForMount,
  weaponKindLabel,
  isLegalPairing,
  gunCapacity,
  describeGroupGuns,
  legalMountsLabel,
  needsDetailEditor,
  WEAPON_KINDS,
  WeaponGroup,
  checkAllowance,
  commonGunnery,
  emptyGroup,
  expandGroups,
  groupWeapons,
  mountForOptionId,
  mountOptionId,
  mountOptionsFor,
  setAllGunnery,
} from "lib/hardpoints";
import {
  EMPTY_MAGAZINE,
  Magazine,
  describeStock,
  fullStock,
  plus,
  typeKey,
} from "lib/magazine";
import { describeWarhead, warheadLabel, warheadsOf } from "lib/warheads";
import { Accordion } from "lib/Accordion";
import { Tooltip } from "react-tooltip";
import { CiCircleQuestion } from "react-icons/ci";
import { unique_ship_name } from "lib/shipnames";
import { Ship } from "lib/entities";
import type { AddShipMsg } from "generated/AddShipMsg";
import { Team, TEAMS, TEAM_CSS } from "lib/teams";
import { MAX_SQUADRON, batchNames, gridPositions, sizeAfterMove } from "lib/squadrons";
import { useSquadronsShown } from "lib/useSquadrons";
import { berthTakes, describeFacilities } from "lib/carriers";
import { mergeGunnersIntoPilot, pilotIsGunner } from "lib/pilotGuns";
import { samePowerSystem } from "lib/power";
import {
  SOFTWARE,
  SOFTWARE_KINDS,
  Software,
  SoftwareKind,
  isLevelled,
  bandwidthOf,
  sameSoftware,
  softwareLabel,
} from "lib/software";

/**
 * Which of a design's auxiliary systems start running.
 *
 * A Harrier's holographic hull is off at the dock and the engineer brings it
 * up, so these are off unless the design says otherwise -- and a scenario can
 * open with one already running by ticking it here.
 */
function defaultFeaturesOn(design: ShipDesignTemplate | undefined): number[] {
  return (design?.features ?? [])
    .map((feature, index) => (feature.default_on ? index : -1))
    .filter((index) => index >= 0);
}

/** Whether two loadouts are the same set of packages. */
function sameSoftwareList(a: Software[], b: Software[]): boolean {
  return (
    a.length === b.length &&
    a.every((package_) => b.some((other) => sameSoftware(package_, other)))
  );
}

/** The same, read back off a ship that already exists. */
function featuresOnFor(ship: Ship, design: ShipDesignTemplate | undefined): number[] {
  const offline = ship.offline ?? [];
  return (design?.features ?? [])
    .map((_feature, index) => index)
    .filter((index) => !offline.some((off) => samePowerSystem(off, {Feature: index})));
}

/**
 * Which software a ship carries, for the referee building a scenario.
 *
 * Installed, not running: a ship can own more than it can run at once, and
 * which of it is up during the fight is the engineer's problem rather than
 * the scenario author's.
 */
function SoftwareEditor(args: {
  software: Software[];
  processing: number;
  /** Whether she may be left with no program: the server gives a ship with none her design's. */
  canBeEmpty: boolean;
  onChange: (software: Software[]) => void;
}) {
  const [kind, setKind] = useState<SoftwareKind>("Evade");
  const [level, setLevel] = useState<number>(SOFTWARE["Evade"].levels[0][0]);

  const add = () => {
    const addition = { kind, level };
    // One level of a package at a time: fitting Evade/2 replaces Evade/1.
    const kept = args.software.filter((installed) => installed.kind !== kind);
    args.onChange([...kept, addition]);
  };

  return (
    <div className="software-editor">
      <h2>Software</h2>
      <ul className="software-editor-list">
        {args.software.length === 0 && (
          <li className="software-row software-none">none</li>
        )}
        {args.software.map((installed) => (
          <li key={`${installed.kind}-${installed.level}`} className="software-row software-on">
            <span className="software-name" title={SOFTWARE[installed.kind].blurb}>
              {softwareLabel(installed)}
            </span>
            <span className="software-bandwidth">{bandwidthOf(installed) || "—"}</span>
            <button
              type="button"
              className="software-remove"
              disabled={args.software.length === 1 && !args.canBeEmpty}
              title={
                args.software.length === 1 && !args.canBeEmpty
                  ? "A ship needs at least one program"
                  : `Remove ${softwareLabel(installed)}`
              }
              onClick={() =>
                args.onChange(args.software.filter((other) => !sameSoftware(other, installed)))
              }
            >
              ×
            </button>
          </li>
        ))}
      </ul>
      <div className="software-add">
        <select
          className="control-input"
          value={kind}
          onChange={(event) => {
            const next = event.target.value as SoftwareKind;
            setKind(next);
            setLevel(SOFTWARE[next].levels[0][0]);
          }}
        >
          {SOFTWARE_KINDS.map((option) => (
            <option key={option} value={option}>
              {SOFTWARE[option].label}
            </option>
          ))}
        </select>
        {isLevelled(kind) && (
          <select
            className="control-input"
            value={level}
            onChange={(event) => setLevel(Number(event.target.value))}
          >
            {SOFTWARE[kind].levels.map(([option, bandwidth]) => (
              <option key={option} value={option}>
                /{option} ({bandwidth} bw)
              </option>
            ))}
          </select>
        )}
        <button type="button" className="control-input blue-button" onClick={add}>
          Add
        </button>
      </div>
    </div>
  );
}

import { addShip, setOrders, setShipController, setSquadron } from "lib/serverManager";
import { useAppSelector } from "state/hooks";
import { aiCrewsSelector, entitiesSelector } from "state/serverSlice";

type AddShipProps = unknown;

/** The most ships one Add makes: five squadrons' worth. */
const MAX_BATCH = 100;

export const AddShip: React.FC<AddShipProps> = () => {
  const entities = useAppSelector(entitiesSelector);
  const shipDesignTemplates = useAppSelector((state) => state.server.templates);
  // Whether this game offers AI crews; without them no AI control is shown.
  const aiCrews = useAppSelector(aiCrewsSelector);

  // Every ship the form can edit: those in play and those held in reserve.
  const placed = useMemo(
    () => [...entities.ships, ...(entities.reserves ?? [])],
    [entities.ships, entities.reserves],
  );
  const shipNames = useMemo(() => placed.map((ship: Ship) => ship.name), [placed]);

  const designRef = useRef<HTMLSelectElement>(null);
  const shipNameRef = useRef<HTMLInputElement>(null);

  // One editor row per *run* of identical weapons rather than one per
  // hardpoint, so a ship with thirty matching turrets is one row and not
  // thirty.  A trailing empty row is always present as the next slot to fill.
  const buildWeaponRows = useCallback(
    (designName: string, existing?: Weapon[], gunnery?: number[]) => {
      const design = shipDesignTemplates[designName];
      if (!design) {
        return [];
      }
      const groups = groupWeapons(existing ?? design.weapons, gunnery ?? []);
      return [...groups, emptyGroup(commonGunnery(groups) ?? DEFAULT_GUNNERY)];
    },
    [shipDesignTemplates],
  );

  // A design that is one particular ship carries its crew, so picking it should
  // bring them aboard rather than leaving a blank form to retype -- which is how
  // HMS Executor ended up with three different crews across three scenarios.
  //
  // Merged onto a blank crew because the server omits fields that are zero or
  // empty (leadership, screen_gunnery), so `crew_skills` arrives with holes in
  // it. A class design has no crew_skills and yields a blank crew as before.
  const crewForDesign = useCallback(
    (designName: string): Crew => {
      const design = shipDesignTemplates[designName];
      const crew = { ...createCrew(), ...(design?.crew_skills ?? {}) };
      return pilotIsGunner(design, design?.weapons ?? []) ? mergeGunnersIntoPilot(crew) : crew;
    },
    [shipDesignTemplates],
  );

  const initialTemplate = useMemo(() => {
    const firstDesign = Object.values(shipDesignTemplates)[0];
    return {
      name: unique_ship_name(entities),
      xpos: "0",
      ypos: "0",
      zpos: "0",
      xvel: "0",
      yvel: "0",
      zvel: "0",
      design: firstDesign.name,
      crew: crewForDesign(firstDesign.name),
      // Seeded with the design's gunnery so the per-weapon gunner boxes agree
      // with the crew the design named.
      armament: buildWeaponRows(
        firstDesign.name,
        undefined,
        crewForDesign(firstDesign.name).gunnery,
      ),
      // Ships are built with sensors up but silent: transmitting is the loudest
      // thing a ship can do, so a scenario opts into it deliberately.
      activeSensors: true,
      transmitting: false,
      team: null as Team | null,
      // Who crews her when the scenario is played, and what she is told.
      ai: false,
      orders: "",
      // The design's loadout, which a scenario can change: a raider refitted
      // with Evade it was never sold with is a reasonable thing to want.
      software: (firstDesign.software ?? []) as Software[],
      // A Harrier's holographic hull and the like. Off unless the design says
      // otherwise -- the engineer brings them up.
      featuresOn: defaultFeaturesOn(firstDesign),
      // The carrier she starts aboard, or null for in space.
      aboard: null as string | null,
      // Held back, out of play and unseen by the players, until the referee
      // releases her.
      reserve: false,
      // The counts of munitions the referee has changed. The rest are what
      // she has, or what her design carries.
      munitions: {} as Partial<Magazine>,
    };
  }, [shipDesignTemplates, entities, buildWeaponRows, crewForDesign]);

  const [addShipData, setAddShipData] = useState(initialTemplate);
  // Several of the design at once, laid out in rows and put in a squadron:
  // a fleet of a hundred is not built one form at a time.
  const [batch, setBatch] = useState({ count: "1", squadron: "", spacing: "250" });
  const [batchProblem, setBatchProblem] = useState<string | null>(null);
  const squadronsShown = useSquadronsShown();
  const batchCount = Math.min(MAX_BATCH, Math.max(1, Math.floor(Number(batch.count) || 1)));
  // Where a new ship of this design could start aboard: a carrier with a
  // berth free that takes her tonnage.
  const carriers = useMemo(() => {
    const tons = shipDesignTemplates[addShipData.design]?.displacement ?? 0;
    return entities.ships.filter(
      (ship) =>
        ship.flight_deck != null &&
        ship.flight_deck.berths_free > 0 &&
        berthTakes(shipDesignTemplates[ship.design], tons),
    );
  }, [entities.ships, shipDesignTemplates, addShipData.design]);

  useEffect(() => {
    const current = placed.find((ship) => ship.name === addShipData.name) || null;
    if (current != null) {
      const template = {
        name: current.name,
        xpos: (current.position[0] / POSITION_SCALE).toString(),
        ypos: (current.position[1] / POSITION_SCALE).toString(),
        zpos: (current.position[2] / POSITION_SCALE).toString(),
        xvel: current.velocity[0].toString(),
        yvel: current.velocity[1].toString(),
        zvel: current.velocity[2].toString(),
        design: current.design,
        crew: current.crew,
        // An existing ship's own armament, which may differ from its design's,
        // and the gunner skill already recorded against each of its weapons.
        armament: buildWeaponRows(
          current.design,
          shipWeapons(current, shipDesignTemplates),
          current.crew?.gunnery,
        ),
        // Absent on the wire means running normally.
        activeSensors: current.active_sensors !== false,
        transmitting: current.transmitting === true,
        team: current.team ?? null,
        ai: current.controller === "AI",
        orders: current.orders ?? "",
        software: current.software ?? shipDesignTemplates[current.design]?.software ?? [],
        featuresOn: featuresOnFor(current, shipDesignTemplates[current.design]),
        // A ship on the plot is in space; one in a berth is not on the list.
        aboard: null,
        reserve: current.reserve === true,
        munitions: {},
      };
      setAddShipData(template);
    }
  }, [addShipData.name, placed, buildWeaponRows, shipDesignTemplates]);

  const handleChange = useMemo(
    () => (event: React.ChangeEvent<HTMLInputElement>) => {
      if (designRef.current) {
        designRef.current.style.color = "black";
      }

      event.target.style.color = "black";
      if (event.target.name === "name") {
        if (shipNames.includes(event.target.value)) {
          event.target.style.color = "green";
          const ship = placed.find((held) => held.name === event.target.value) ?? null;
          if (ship != null) {
            setAddShipData({
              name: event.target.value,
              xpos: (ship.position[0] / POSITION_SCALE).toString(),
              ypos: (ship.position[1] / POSITION_SCALE).toString(),
              zpos: (ship.position[2] / POSITION_SCALE).toString(),
              xvel: ship.velocity[0].toString(),
              yvel: ship.velocity[1].toString(),
              zvel: ship.velocity[2].toString(),
              design: ship.design,
              crew: ship.crew,
              armament: buildWeaponRows(
                ship.design,
                shipWeapons(ship, shipDesignTemplates),
                ship.crew?.gunnery,
              ),
              // Absent on the wire means running normally.
              activeSensors: ship.active_sensors !== false,
              transmitting: ship.transmitting === true,
              team: ship.team ?? null,
              ai: ship.controller === "AI",
              orders: ship.orders ?? "",
              software: ship.software ?? shipDesignTemplates[ship.design]?.software ?? [],
              featuresOn: featuresOnFor(ship, shipDesignTemplates[ship.design]),
              aboard: null,
              reserve: ship.reserve === true,
              munitions: {},
            });
          }
        }
      }
      setAddShipData({
        ...addShipData,
        [event.target.name]: event.target.value,
      });
    },
    [
      designRef,
      shipNames,
      placed,
      setAddShipData,
      addShipData,
      buildWeaponRows,
      shipDesignTemplates,
    ],
  );

  // What she would carry if the referee changed nothing: what she has now or,
  // for a new or refitted ship, what her design gives her.
  const { armedWith, carried } = useMemo(() => {
    const design = shipDesignTemplates[addShipData.design];
    if (design == null) {
      return { armedWith: [] as Weapon[], carried: EMPTY_MAGAZINE };
    }
    const { weapons } = expandGroups(addShipData.armament, design.displacement);
    const ship = placed.find((held) => held.name === addShipData.name);
    if (ship != null && ship.design === design.name && sameWeapons(weapons, shipWeapons(ship, shipDesignTemplates))) {
      return { armedWith: weapons, carried: (ship.loaded ?? []).reduce(plus, ship.magazine ?? EMPTY_MAGAZINE) };
    }
    const refit = sameWeapons(weapons, design.weapons) ? undefined : weapons;
    return { armedWith: weapons, carried: fullStock(design, refit) };
  }, [addShipData.design, addShipData.armament, addShipData.name, placed, shipDesignTemplates]);

  const handleSubmit = useCallback(
    (event: React.FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      const name = addShipData.name;
      const position: [number, number, number] = [
        Number(addShipData.xpos) * POSITION_SCALE,
        Number(addShipData.ypos) * POSITION_SCALE,
        Number(addShipData.zpos) * POSITION_SCALE,
      ];
      const velocity: [number, number, number] = [
        Number(addShipData.xvel),
        Number(addShipData.yvel),
        Number(addShipData.zvel),
      ];

      const design: string = addShipData.design;
      setAddShipData({ ...addShipData, design: design });

      // Groups flatten to a dense list here: `weapon_id` stays a 0-based index
      // into the ship's weapons, exactly as FireAction and BoostTarget assume,
      // and `gunnery` is emitted index-aligned with it so weapon N and the
      // skill firing it always carry the same id.  Rows are a UI concept and
      // never go over the wire.
      // Batteries are split by the hull's limit, as the server would, so each
      // one keeps its own gunner.
      const { weapons, gunnery } = expandGroups(
        addShipData.armament,
        shipDesignTemplates[design]?.displacement ?? 0,
      );
      // A lone pilot has no gunners: their skill is the crew panel's
      // "Pilot's gunnery".
      const alone = pilotIsGunner(shipDesignTemplates[design], weapons);
      const crew = { ...addShipData.crew, gunnery: alone ? [] : gunnery };
      const designWeapons = shipDesignTemplates[design]?.weapons ?? [];
      // Send nothing when the armament is just the design's, so an unmodified
      // ship keeps inheriting from its design rather than freezing a copy.
      const armament = sameWeapons(weapons, designWeapons) ? undefined : weapons;

      const revision: AddShipMsg = {
        name,
        position,
        velocity,
        design,
        crew,
        weapons: armament,
        active_sensors: addShipData.activeSensors,
        transmitting: addShipData.transmitting,
        team: addShipData.team ?? undefined,
        controller: aiCrews && addShipData.ai ? "AI" : undefined,
        orders: addShipData.orders.trim() === "" ? undefined : addShipData.orders.trim(),
        // A new ship with her design's own loadout leaves it out and inherits
        // it. For a ship already placed, left out means she keeps what she has.
        software:
          !shipNames.includes(name) &&
          sameSoftwareList(addShipData.software, shipDesignTemplates[design]?.software ?? [])
            ? undefined
            : addShipData.software,
        features_on: addShipData.featuresOn,
        // Into the carrier's berth rather than space: the scenario file's
        // `aboard`. Only for a new ship; one on the plot stays there.
        aboard: shipNames.includes(name) ? undefined : (addShipData.aboard ?? undefined),
        reserve: addShipData.reserve,
        // Everything she is to carry, in her mounts and stores together. Left
        // out, she keeps what she has or, if new or refitted, takes what her
        // design carries.
        magazine:
          Object.keys(addShipData.munitions).length === 0 ? undefined : { ...carried, ...addShipData.munitions },
      };

      setBatchProblem(null);
      const berthsFree = carriers.find((c) => c.name === addShipData.aboard)?.flight_deck?.berths_free;
      if (!shipNames.includes(name) && addShipData.aboard != null && berthsFree != null && batchCount > berthsFree) {
        setBatchProblem(`${addShipData.aboard} has ${berthsFree} berth${berthsFree === 1 ? "" : "s"} free; ${batchCount} would not fit.`);
        return;
      }
      if (batchCount > 1 && !shipNames.includes(name)) {
        // A name typed before squadrons were switched off is not acted on.
        const squadronName = squadronsShown ? batch.squadron.trim() : "";
        if (squadronName !== "") {
          const size = sizeAfterMove(entities.ships, addShipData.team, squadronName, []) + batchCount;
          if (size > MAX_SQUADRON) {
            setBatchProblem(`A squadron holds at most ${MAX_SQUADRON} ships; ${squadronName} would have ${size}.`);
            return;
          }
        }
        const names = batchNames(name, batchCount, shipNames);
        const spacing = Math.max(0, Number(batch.spacing) || 0) * POSITION_SCALE;
        gridPositions(position, batchCount, spacing).forEach((at, i) =>
          addShip({ ...revision, name: names[i], position: at }),
        );
        // After the ships exist: the server puts only ships it has in a
        // squadron, and it takes requests in the order they were sent.
        if (squadronName !== "") {
          setSquadron(names, squadronName);
        }
      } else {
        addShip(revision);
      }
      setAddShipData(initialTemplate);
      setBatch({ ...batch, count: "1" });
      shipNameRef.current!.style.color = "black";
    },
    [addShipData, entities, initialTemplate, shipNameRef, shipDesignTemplates, batch, batchCount, shipNames, carriers, aiCrews, squadronsShown, carried],
  );

  // Changing the design changes the allowance, the default armament and, for a
  // design that names one, the crew -- so all three are rebuilt from the new
  // design rather than carried over from the old one.
  const handleDesignChange = useCallback(
    (design: string) => {
      const crew = crewForDesign(design);
      setAddShipData({
        ...addShipData,
        design: design,
        crew,
        armament: buildWeaponRows(design, undefined, crew.gunnery),
        software: shipDesignTemplates[design]?.software ?? [],
        featuresOn: defaultFeaturesOn(shipDesignTemplates[design]),
        munitions: {},
      });
    },
    [addShipData, setAddShipData, buildWeaponRows, crewForDesign, shipDesignTemplates],
  );

  const handleWeaponsChange = useCallback(
    (armament: WeaponGroup[]) => {
      const design = shipDesignTemplates[addShipData.design];
      const alone = (groups: WeaponGroup[]) =>
        pilotIsGunner(design, expandGroups(groups, design?.displacement ?? 0).weapons);
      const [was, is] = [alone(addShipData.armament), alone(armament)];
      // A refit that gives a one-seat craft a gunner, or takes them away,
      // carries the skill across rather than starting again at 0.
      const pilotSkill = addShipData.crew.pilot_gunnery ?? 0;
      if (was && !is) {
        setAddShipData({ ...addShipData, armament: setAllGunnery(armament, pilotSkill) });
      } else if (is && !was) {
        const gunnery = expandGroups(addShipData.armament, design?.displacement ?? 0).gunnery;
        const crew = mergeGunnersIntoPilot({ ...addShipData.crew, gunnery });
        setAddShipData({ ...addShipData, armament, crew });
      } else {
        setAddShipData({ ...addShipData, armament });
      }
    },
    [addShipData, setAddShipData, shipDesignTemplates],
  );

  const handleCrewChange = useCallback(
    (crew: Crew) => {
      setAddShipData({ ...addShipData, crew: crew });
    },
    [addShipData, setAddShipData],
  );

  const updating = shipNames.includes(addShipData.name);
  const updateOrAddLabel = updating ? "Update" : batchCount > 1 ? `Add ${batchCount}` : "Add";

  return (
    <Accordion id="add-ship-header" title="Add Ship" initialOpen={false} tutorial="builder-add-ship">
      <form id="add-ship" className="control-form" onSubmit={handleSubmit}>
        <div id="add-ship-top-part">
          <label className="control-label">
            Name
            <input
              id="add-ship-name-input"
              className="control-name-input control-input"
              name="name"
              type="text"
              onChange={handleChange}
              value={addShipData.name}
              ref={shipNameRef}
            />
          </label>
          <label className="control-label">
            Position (km)
            <div className="coordinate-input">
              <input
                className="control-input"
                name="xpos"
                type="text"
                value={addShipData.xpos}
                onChange={handleChange}
              />
              <input
                className="control-input"
                name="ypos"
                type="text"
                value={addShipData.ypos}
                onChange={handleChange}
              />
              <input
                className="control-input"
                name="zpos"
                type="text"
                value={addShipData.zpos}
                onChange={handleChange}
              />
            </div>
          </label>
          <label className="control-label">
            Velocity (m/s)
            <div className="coordinate-input">
              <input
                className="control-input"
                name="xvel"
                type="text"
                value={addShipData.xvel}
                onChange={handleChange}
              />
              <input
                className="control-input"
                name="yvel"
                type="text"
                value={addShipData.yvel}
                onChange={handleChange}
              />
              <input
                className="control-input"
                name="zvel"
                type="text"
                value={addShipData.zvel}
                onChange={handleChange}
              />
            </div>
          </label>
          <ShipDesignList
            shipDesignName={addShipData.design}
            setShipDesignName={handleDesignChange}
            shipDesigns={shipDesignTemplates}
          />
          <div className="emissions-row">
            <label
              className="emissions-toggle"
              title="Active radar/lidar. A ship running dark acquires no new contacts and cannot sensor lock, but stops handing opponents DM+2 to find it.">
              <input
                type="checkbox"
                checked={addShipData.activeSensors}
                onChange={(event) =>
                  setAddShipData({
                    ...addShipData,
                    activeSensors: event.target.checked,
                  })
                }
              />
              Active sensors
            </label>
            <label
              className="emissions-toggle"
              title="Transponder and radio comms. DM+6 to anyone hunting this ship. Turn off for a ship that is meant to be lurking.">
              <input
                type="checkbox"
                checked={addShipData.transmitting}
                onChange={(event) =>
                  setAddShipData({
                    ...addShipData,
                    transmitting: event.target.checked,
                  })
                }
              />
              Transmit
            </label>
            <label
              className="emissions-toggle"
              title="Out of play until you release her from the Reserves panel: the players see nothing of her, not even a dot. She appears at once where she was put, moving as she was.">
              <input
                type="checkbox"
                checked={addShipData.reserve}
                disabled={addShipData.aboard != null}
                onChange={(event) =>
                  setAddShipData({
                    ...addShipData,
                    reserve: event.target.checked,
                  })
                }
              />
              Hold in reserve
            </label>
            {(shipDesignTemplates[addShipData.design]?.features ?? []).map((feature, index) =>
              (feature.power ?? 0) > 0 ? (
                <label
                  key={feature.name}
                  className="emissions-toggle"
                  title={`${feature.name}: draws ${feature.power} Power while it is running.`}>
                  <input
                    type="checkbox"
                    checked={addShipData.featuresOn.includes(index)}
                    onChange={(event) =>
                      setAddShipData({
                        ...addShipData,
                        featuresOn: event.target.checked
                          ? [...addShipData.featuresOn, index]
                          : addShipData.featuresOn.filter((on) => on !== index),
                      })
                    }
                  />
                  {feature.name}
                </label>
              ) : (
                // A fitting has no switch: say it is aboard and leave it.
                <span key={feature.name} className="emissions-toggle ship-fitting" title="Fitted to this hull">
                  {feature.name}
                </span>
              )
            )}
            {/* The computer's loadout. A design arrives with what the book
                sold it; a scenario can refit it, and Bandwidth is only
                checked when the ship tries to run it all at once. */}
            <SoftwareEditor
              software={addShipData.software}
              processing={shipDesignTemplates[addShipData.design]?.computer ?? 0}
              canBeEmpty={(shipDesignTemplates[addShipData.design]?.software ?? []).length === 0}
              onChange={(software) => setAddShipData({...addShipData, software})}
            />
          </div>
          {/* Who sails her: her side, whether the AI crews her, and its
              orders. A section of its own -- in the sensors row it ran off
              the panel's edge. */}
          <div className="add-ship-crewing">
            <label
              className="emissions-toggle"
              data-tutorial="builder-ship-team"
              title="Which side this ship is on. Teams are colour-coded in the view.">
              Team
              <select
                className="team-select"
                value={addShipData.team ?? ""}
                style={{
                  color: addShipData.team
                    ? TEAM_CSS[addShipData.team]
                    : undefined,
                }}
                onChange={(event) =>
                  setAddShipData({
                    ...addShipData,
                    team: (event.target.value || null) as Team | null,
                  })
                }
              >
                <option value="">None</option>
                {TEAMS.map((t) => (
                  <option key={t} value={t}>
                    {t}
                  </option>
                ))}
              </select>
            </label>
            {/* Start her in a carrier's berth. A new ship only, and only
                where a carrier has room for her. */}
            {!updating && carriers.length > 0 && (
              <label
                className="emissions-toggle"
                title="Start her aboard this carrier, in a berth, rather than in space. She takes the carrier's position and, if she has none, its team.">
                Aboard
                <select
                  className="team-select"
                  aria-label="Carrier to start aboard"
                  value={addShipData.aboard ?? ""}
                  onChange={(event) =>
                    setAddShipData({ ...addShipData, aboard: event.target.value || null })
                  }
                >
                  <option value="">In space</option>
                  {carriers.map((carrier) => (
                    <option key={carrier.name} value={carrier.name}>
                      {carrier.name} ({carrier.flight_deck?.berths_free} berth
                      {carrier.flight_deck?.berths_free === 1 ? "" : "s"} free)
                    </option>
                  ))}
                </select>
              </label>
            )}
            {/* How many to add. A new ship only: an existing one is updated
                alone. */}
            {!updating && (
              <label
                className="emissions-toggle"
                title="Add this many of the design at once, named from the name above (Lance 01, Lance 02, ...) and laid out five abreast around the position.">
                Count
                <input
                  className="control-input add-ship-count"
                  type="number"
                  min={1}
                  max={MAX_BATCH}
                  aria-label="How many to add"
                  value={batch.count}
                  onChange={(event) => setBatch({ ...batch, count: event.target.value })}
                />
              </label>
            )}
            {!updating && batchCount > 1 && (
              <>
                {squadronsShown && (
                  <label className="emissions-toggle" title="Put them all in this squadron of their team. Blank for none.">
                    Squadron
                    <input
                      className="control-input add-ship-squadron"
                      type="text"
                      maxLength={40}
                      aria-label="Squadron for the new ships"
                      placeholder="None"
                      value={batch.squadron}
                      onChange={(event) => setBatch({ ...batch, squadron: event.target.value })}
                    />
                  </label>
                )}
                <label className="emissions-toggle" title="How far apart they start, in km. Short range is 1,250 km.">
                  Spacing (km)
                  <input
                    className="control-input add-ship-count"
                    type="number"
                    min={0}
                    aria-label="Spacing in km"
                    value={batch.spacing}
                    onChange={(event) => setBatch({ ...batch, spacing: event.target.value })}
                  />
                </label>
              </>
            )}
            {/* A game without AI crews shows nothing about them. */}
            {aiCrews && (
              <>
            <label
              className="emissions-toggle"
              title="Crewed by the AI when the scenario is played: it plans and acts every round on its own, against its orders.">
              <input
                type="checkbox"
                checked={addShipData.ai}
                onChange={(event) => setAddShipData({ ...addShipData, ai: event.target.checked })}
              />
              AI crew
            </label>
            {/* Orders follow the AI box: they are what an AI crew plans
                against, so they appear once there is one to give them to. */}
            {ORDERS_ENABLED && addShipData.ai && (
              <label className="add-ship-orders" title="Standing orders, in plain English. The AI crew plans against them every round.">
                Orders
                <textarea
                  className="ship-command-orders-text"
                  rows={2}
                  placeholder="None. For example: hold at Very Long and cripple her drive; do not destroy her."
                  value={addShipData.orders}
                  onChange={(event) => setAddShipData({ ...addShipData, orders: event.target.value })}
                />
              </label>
            )}
              </>
            )}
          </div>
        </div>
        <hr />
        <HardpointList
          design={shipDesignTemplates[addShipData.design]}
          groups={addShipData.armament}
          setGroups={handleWeaponsChange}
        />
        <MunitionsEditor
          weapons={armedWith}
          carried={carried}
          changes={addShipData.munitions}
          setChanges={(munitions) => setAddShipData({ ...addShipData, munitions })}
        />
        <hr />
        <CrewBuilder
          shipName={addShipData.name}
          currentCrew={addShipData.crew}
          updateCrew={handleCrewChange}
        />
        <input
          className="control-input control-button blue-button"
          type="submit"
          value={updateOrAddLabel}
        />
        {batchProblem != null && <p className="squadrons-problem">{batchProblem}</p>}
      </form>
      {aiCrews && <AiTeams ships={entities.ships} />}
      <SideCosts ships={entities.ships} designs={shipDesignTemplates} />
    </Accordion>
  );
};

/** The most of any one type of munition the server accepts (`MAX_MUNITIONS`). */
const MAX_MUNITIONS = 1_000_000;

/**
 * What a ship carries to shoot, and how many of each type: a line that says
 * so, which opens on a count to set for each. Nothing for a ship with no
 * launcher or sandcaster.
 */
export function MunitionsEditor(args: {
  weapons: Weapon[];
  /** What she carries with nothing changed. */
  carried: Magazine;
  changes: Partial<Magazine>;
  setChanges: (changes: Partial<Magazine>) => void;
}) {
  const kinds = new Set(args.weapons.flatMap(weaponKinds));
  const stock = { ...args.carried, ...args.changes };
  const groups = [
    ...(["Missile", "Torpedo"] as const)
      .filter((kind) => kinds.has(kind))
      .map((kind) => ({
        name: kind === "Missile" ? "Missiles" : "Torpedoes",
        rows: warheadsOf(kind).map((warhead) => ({
          key: typeKey(kind, warhead),
          label: warheadLabel(warhead),
          tip: describeWarhead(kind, warhead),
        })),
      })),
    ...(kinds.has("Sand")
      ? [{ name: "Sand", rows: [{ key: "sand" as const, label: "canisters", tip: "One to a cloud of sand." }] }]
      : []),
  ];
  if (groups.length === 0) {
    return null;
  }
  const setCount = (key: keyof Magazine, value: string) => {
    const count = Math.min(MAX_MUNITIONS, Math.max(0, Math.floor(Number(value) || 0)));
    const changes = { ...args.changes, [key]: count };
    if (count === (args.carried[key] ?? 0)) {
      delete changes[key];
    }
    args.setChanges(changes);
  };
  return (
    <details className="munitions-editor">
      <summary title="Everything aboard, in her mounts and stores together. Open to set how many of each type.">
        Munitions: {describeStock(stock) || "none"}
      </summary>
      {groups.map(({ name, rows }) => (
        <fieldset key={name} className="munitions-grid">
          <legend>{name}</legend>
          {rows.map(({ key, label, tip }) =>
            key == null ? null : (
              <label key={key} title={tip}>
                <input
                  className="control-input munitions-count"
                  name={`munitions-${key}`}
                  type="number"
                  min={0}
                  max={MAX_MUNITIONS}
                  value={stock[key] ?? 0}
                  onChange={(event) => setCount(key, event.target.value)}
                />
                {label}
              </label>
            ),
          )}
        </fieldset>
      ))}
    </details>
  );
}

/**
 * What each side has spent, by its designs' prices: the yardstick for an even
 * scenario, and one day a budget (Trillion Credit Squadron). A ship refitted in
 * the scenario counts at her design's price, since a refit's weapons are not
 * priced here; ships whose design has no price are counted but not costed.
 */
function SideCosts(args: { ships: Ship[]; designs: ShipDesignTemplates }) {
  const sides = [...TEAMS, null].flatMap((team) => {
    const ships = args.ships.filter((ship) => (ship.team ?? null) === team);
    if (ships.length === 0) {
      return [];
    }
    const priced = ships.filter((ship) => args.designs[ship.design]?.cost_mcr != null);
    const total = priced.reduce((sum, ship) => sum + (args.designs[ship.design]?.cost_mcr ?? 0), 0);
    const refits = ships.filter((ship) => ship.weapons != null).length;
    return [{ team, ships: ships.length, unpriced: ships.length - priced.length, total, refits }];
  });
  if (sides.length === 0) {
    return null;
  }
  return (
    <div className="side-costs" title="Each side's ships, at their designs' purchase prices.">
      Cost by side:
      {sides.map((side) => (
        <span key={side.team ?? "none"} style={{ color: side.team ? TEAM_CSS[side.team] : undefined }}>
          {side.team ?? "No team"} {formatMcr(side.total)} ({side.ships} ship{side.ships === 1 ? "" : "s"}
          {side.unpriced > 0 ? `, ${side.unpriced} unpriced` : ""}
          {side.refits > 0 ? `, ${side.refits} refitted at design price` : ""})
        </span>
      ))}
    </div>
  );
}

/**
 * Crew a whole team by AI in one go: every ship on it, as the scenario will be
 * played. A team is shown as AI when all its ships are; ticking it hands every
 * one of them over, unticking takes them all back. Single ships are set in the
 * ship form.
 *
 * A ticked team gets one orders box: its fleet's orders, which every ship
 * of the team carries. A ship's own orders, set in the ship form, are kept
 * alongside them.
 */
function AiTeams(args: { ships: Ship[] }) {
  const teams = TEAMS.filter((team) => args.ships.some((ship) => ship.team === team));
  if (teams.length === 0) {
    return null;
  }
  return (
    <div className="ai-teams-block">
      <div className="ai-teams" title="Crew every ship on a team by AI when the scenario is played.">
        AI-crewed teams:
        {teams.map((team) => {
          const ships = args.ships.filter((ship) => ship.team === team);
          const all = ships.every((ship) => ship.controller === "AI");
          return (
            <label key={team} className="emissions-toggle" style={{ color: TEAM_CSS[team] }}>
              <input
                type="checkbox"
                checked={all}
                onChange={() => ships.forEach((ship) => setShipController(ship.name, all ? "Human" : "AI"))}
              />
              {team}
            </label>
          );
        })}
      </div>
      {teams
        .map((team) => ({ team, ships: args.ships.filter((ship) => ship.team === team) }))
        .filter(({ ships }) => ships.every((ship) => ship.controller === "AI"))
        .map(({ team, ships }) => (
          <TeamOrdersBox key={team} team={team} ships={ships} />
        ))}
    </div>
  );
}

/** One AI-crewed team's fleet orders, which every ship of the team carries. */
function TeamOrdersBox(args: { team: Team; ships: Ship[] }) {
  const current = args.ships.find((ship) => ship.fleet_orders)?.fleet_orders ?? "";
  const [draft, setDraft] = useState(current);
  // Someone changed the orders: show them as they now stand.
  useEffect(() => setDraft(current), [current]);

  const commit = () => {
    if (draft.trim() === current || args.ships.length === 0) {
      return;
    }
    setOrders(args.ships[0].name, draft, "Fleet");
  };

  return (
    <label className="add-ship-orders team-orders" style={{ color: TEAM_CSS[args.team] }}>
      {args.team} fleet&apos;s orders
      <textarea
        className="ship-command-orders-text"
        rows={2}
        placeholder="None. For example: destroy or drive off the corsairs; do not lose the flagship."
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
      />
    </label>
  );
}

// Two armaments are the same when they are the same weapons in the same order.
// Used to decide whether a ship needs its own weapon list at all.
const sameWeapons = (a: Weapon[], b: Weapon[]) =>
  a.length === b.length &&
  a.every(
    (weapon, index) =>
      weapon.kind === b[index].kind &&
      weaponToString(weapon) === weaponToString(b[index]),
  );

// One row per run of identical weapons — count, mount, weapon and the gunner
// skill serving them — with a running total against what the hull allows.  The
// allowance is advisory: the engine never validates armament, so an
// over-allowance ship is flagged but still submittable.
function HardpointList(args: {
  design: ShipDesignTemplate | undefined;
  groups: WeaponGroup[];
  setGroups: (groups: WeaponGroup[]) => void;
}) {
  const displacement = args.design?.displacement ?? 0;
  const designTl = args.design?.tl ?? 0;

  const report = useMemo(
    () => checkAllowance(args.groups, displacement, designTl),
    [args.groups, displacement, designTl],
  );

  // With no gunners aboard there are no gunner skills to set here.
  const pilotOnly = useMemo(
    () => pilotIsGunner(args.design, expandGroups(args.groups, displacement).weapons),
    [args.design, args.groups, displacement],
  );

  const bulkGunnery = useMemo(() => commonGunnery(args.groups), [args.groups]);

  // Which row is open in the detail editor, if any.
  const [detailRow, setDetailRow] = useState<number | null>(null);

  // Small craft cannot carry a double or triple turret, or a bay at all, so
  // those are not offered on a firmpoint hull.
  const options = useMemo(
    () => mountOptionsFor(report.allowance.kind),
    [report.allowance.kind],
  );

  const replaceRow = useCallback(
    (index: number, group: WeaponGroup) => {
      const next = args.groups.slice();
      next[index] = group;
      // Filling the last row opens a fresh one beneath it, so there is always
      // somewhere to add the next mount without hunting for a button.
      if (group.mount !== null && index === next.length - 1) {
        next.push(emptyGroup(group.gunnery));
      }
      args.setGroups(next);
    },
    [args],
  );

  const handleMountChange = useCallback(
    (index: number, optionId: string) => {
      const mount = mountForOptionId(optionId);
      // Clearing a row removes it outright rather than leaving a hole; the
      // trailing empty row is the only empty one the editor keeps.
      if (mount === null && index < args.groups.length - 1) {
        args.setGroups(args.groups.filter((_, i) => i !== index));
        return;
      }
      // Not every weapon fits every mount, so switching to a bay while holding
      // a sandcaster has to move the weapon too.  Falling back to the first
      // legal option keeps the row valid instead of leaving it unfireable.
      const group = args.groups[index];
      const kind = isLegalPairing(group.kind, mount)
        ? group.kind
        : (weaponKindsForMount(mount)[0] ?? group.kind);
      // A mount holds a fixed number of guns, so changing it resizes the list.
      // Dropping to a single-gun mount makes the row uniform again.
      const size = gunCapacity(mount);
      const guns =
        group.guns == null || size < 2
          ? undefined
          : Array.from({ length: size }, (_unused, n) => group.guns![n] ?? { kind });
      replaceRow(index, { ...group, mount, kind, guns });
    },
    [args, replaceRow],
  );

  const handleKindChange = useCallback(
    (index: number, kind: string) => {
      const group = args.groups[index];
      if (kind === CUSTOMIZE_OPTION) {
        setDetailRow(index);
        return;
      }
      // Choosing a single weapon makes the mount uniform again.  Clearing the
      // gun list matters: leaving it would show the new kind while still
      // writing the old guns.
      replaceRow(index, { ...group, kind: kind as WeaponType, guns: undefined });
    },
    [args.groups, replaceRow],
  );

  // Zero is allowed so the field can be cleared mid-edit; a zero-count row
  // simply contributes no weapons.
  const handleCountChange = useCallback(
    (index: number, value: string) =>
      replaceRow(index, {
        ...args.groups[index],
        count: Math.max(0, Math.floor(Number(value) || 0)),
      }),
    [args.groups, replaceRow],
  );

  const handleGunneryChange = useCallback(
    (index: number, value: string) =>
      replaceRow(index, {
        ...args.groups[index],
        gunnery: Math.max(0, Math.floor(Number(value) || 0)),
      }),
    [args.groups, replaceRow],
  );

  const handleBulkGunneryChange = useCallback(
    (value: string) =>
      args.setGroups(
        setAllGunnery(args.groups, Math.max(0, Math.floor(Number(value) || 0))),
      ),
    [args],
  );

  if (!args.design) {
    return <></>;
  }

  const { allowance } = report;
  const allowanceLabel =
    allowance.kind === "hardpoints" ? "Hardpoints" : "Firmpoints";

  return (
    <div className="hardpoint-list">
      <div className="hardpoint-header">
        <h3 className="hardpoint-title">{allowanceLabel}</h3>
        <span
          className={
            report.overAllowance
              ? "hardpoint-usage hardpoint-over"
              : "hardpoint-usage"
          }
        >
          {report.used} of {allowance.total} used
        </span>
      </div>
      {pilotOnly ? (
        <p className="hardpoint-bulk-gunnery">
          One seat: the pilot is the gunner. Set Pilot&apos;s gunnery below.
        </p>
      ) : (
        <label className="hardpoint-bulk-gunnery">
          Gunner skill
          <input
            className="control-input hardpoint-gunnery"
            name="hardpoint-bulk-gunnery"
            type="number"
            min={0}
            /* Blank once any row is overridden, rather than implying agreement
               the armament does not have. */
            value={bulkGunnery ?? ""}
            placeholder="mixed"
            aria-label="Gunner skill for every weapon"
            onChange={(event) => handleBulkGunneryChange(event.target.value)}
          />
        </label>
      )}
      <div className="hardpoint-row hardpoint-column-labels">
        <span>Qty</span>
        <span>Mount</span>
        <span className={pilotOnly ? "hardpoint-weapon-wide" : undefined}>Weapon</span>
        {!pilotOnly && <span>Skill</span>}
      </div>
      {args.groups.map((group, index) => {
        const optionId = mountOptionId(group.mount);
        const problem = report.rowProblems[index];
        const empty = group.mount === null;
        const rowOptions =
          optionId != null && !options.some((option) => option.id === optionId)
            ? [...options, ...MOUNT_OPTIONS.filter((o) => o.id === optionId)]
            : options;
        return (
          <div
            className="hardpoint-row"
            key={"hardpoint-" + index}
            title={problem ?? undefined}
          >
            <input
              className={
                problem
                  ? "control-input hardpoint-count hardpoint-over"
                  : "control-input hardpoint-count"
              }
              name={"hardpoint-count-" + index}
              type="number"
              min={0}
              aria-label={"Number of mounts in group " + (index + 1)}
              title={
                group.battery
                  ? `${group.count} mounts in batteries of up to ${batteryLimit(displacement)}`
                  : undefined
              }
              value={empty ? "" : group.count}
              disabled={empty}
              onChange={(event) => handleCountChange(index, event.target.value)}
            />
            <select
              className={
                empty
                  ? "select-dropdown control-input hardpoint-mount hardpoint-mount-wide"
                  : "select-dropdown control-input hardpoint-mount"
              }
              name={"hardpoint-mount-" + index}
              aria-label={"Group " + (index + 1) + " mount"}
              value={optionId ?? "unsupported"}
              onChange={(event) => handleMountChange(index, event.target.value)}
            >
              {/* A mount no option covers (a mixed turret stored oddly, say)
                  still has to be visible rather than silently rewritten. */}
              {optionId === null && group.mount != null && (
                <option value="unsupported">
                  {weaponToString({ kind: group.kind, mount: group.mount })}
                </option>
              )}
              {/* A design may already carry a mount this hull may not choose —
                  an out-of-allowance turret, say.  Keep it listed so the row
                  shows what the ship really has instead of blanking. */}
              {rowOptions.map((option) => (
                <option key={option.id} value={option.id}>
                  {option.label}
                </option>
              ))}
            </select>
            {!empty && (
              <select
                className={
                  pilotOnly
                    ? "select-dropdown control-input hardpoint-weapon hardpoint-weapon-wide"
                    : "select-dropdown control-input hardpoint-weapon"
                }
                name={"hardpoint-weapon-" + index}
                aria-label={"Group " + (index + 1) + " weapon"}
                value={needsDetailEditor(group) ? CUSTOMIZE_OPTION : group.kind}
                onChange={(event) => handleKindChange(index, event.target.value)}
              >
                {/* A design may name a weapon kind this build does not list.
                    Keep it selectable so existing data is never silently
                    rewritten. */}
                {!needsDetailEditor(group) && !WEAPON_KINDS.includes(group.kind) && (
                  <option value={group.kind}>{weaponKindLabel(group.kind)}</option>
                )}
                {/* Every weapon is listed, with the ones this mount cannot hold
                    greyed out rather than hidden.  Omitting them made a missing
                    weapon look like a broken list instead of a rule -- there is
                    no ion turret, and that is worth showing rather than hiding. */}
                {WEAPON_KINDS.map((kind) => {
                  const legal = isLegalPairing(kind, group.mount);
                  return (
                    <option
                      key={kind}
                      value={kind}
                      disabled={!legal}
                      title={
                        legal
                          ? undefined
                          : `${weaponKindLabel(kind)} needs ${legalMountsLabel(kind)}`
                      }
                    >
                      {legal
                        ? weaponKindLabel(kind)
                        : `${weaponKindLabel(kind)} — needs ${legalMountsLabel(kind)}`}
                    </option>
                  );
                })}
                {/* Anything the four columns cannot express -- a turret of
                    different weapons, or any Advantage fitted to a gun -- opens
                    the detail editor.  When the row already is one of those,
                    this entry is what the cell shows, naming the real contents
                    rather than pretending a single weapon is selected. */}
                <option value={CUSTOMIZE_OPTION}>
                  {needsDetailEditor(group)
                    ? describeGroupGuns(group)
                    : "Customize\u2026"}
                </option>
              </select>
            )}
            {!empty && !pilotOnly && (
              <input
                className="control-input hardpoint-gunnery"
                name={"hardpoint-gunnery-" + index}
                type="number"
                min={0}
                aria-label={"Group " + (index + 1) + " gunner skill"}
                value={group.gunnery}
                onChange={(event) =>
                  handleGunneryChange(index, event.target.value)
                }
              />
            )}
          </div>
        );
      })}
      {report.problems.map((problem) => (
        <div className="hardpoint-problem" key={problem}>
          {problem}
        </div>
      ))}
      {detailRow != null && args.groups[detailRow] != null && (
        <WeaponDetailDialog
          group={args.groups[detailRow]}
          index={detailRow}
          onChange={(group) => replaceRow(detailRow, group)}
          onClose={() => setDetailRow(null)}
        />
      )}
    </div>
  );
}

/**
 * Detail editor for one hardpoint row.
 *
 * The inline row handles the common case -- a mount of identical, unmodified
 * weapons -- in four columns.  Anything past that (a turret holding different
 * weapons, or any Advantage fitted to a gun) needs more room than a side panel
 * has, so it moves here.  Both kind and modifiers are per-gun properties, which
 * is why this lists guns rather than hanging anything off the mount.
 */
const WeaponDetailDialog = (props: {
  group: WeaponGroup;
  index: number;
  onChange: (group: WeaponGroup) => void;
  onClose: () => void;
}) => {
  const { group, onChange, onClose } = props;
  const mount = group.mount;
  const size = gunCapacity(mount);

  // Editing always works on an explicit gun list, even for a uniform mount, so
  // the dialog has one shape.  It collapses back on close if nothing differs.
  const guns: Gun[] =
    group.guns ??
    Array.from({ length: size }, () => ({
      kind: group.kind,
      modifiers: group.modifiers,
    }));

  const commit = (next: Gun[]) => {
    const uniformKind = next.every((gun) => gun.kind === next[0].kind);
    const sameMods = next.every(
      (gun) =>
        JSON.stringify(gun.modifiers ?? []) ===
        JSON.stringify(next[0].modifiers ?? []),
    );
    // A mount whose guns all match is an ordinary uniform one again, and is
    // stored that way so the row and the wire stay simple.
    if (uniformKind && sameMods) {
      onChange({
        ...group,
        kind: next[0].kind,
        modifiers: next[0].modifiers ?? [],
        guns: undefined,
      });
    } else {
      onChange({ ...group, kind: next[0].kind, guns: next });
    }
  };

  const setGunKind = (gunIndex: number, kind: WeaponType) =>
    commit(guns.map((gun, n) => (n === gunIndex ? { ...gun, kind } : gun)));

  const toggleModifier = (gunIndex: number, modifier: WeaponModifier) =>
    commit(
      guns.map((gun, n) => {
        if (n !== gunIndex) {
          return gun;
        }
        const current = gun.modifiers ?? [];
        return {
          ...gun,
          modifiers: current.includes(modifier)
            ? current.filter((m) => m !== modifier)
            : [...current, modifier],
        };
      }),
    );

  return (
    <div className="weapon-detail-backdrop" onClick={onClose}>
      <div
        className="weapon-detail-dialog"
        onClick={(event) => event.stopPropagation()}
      >
        <h2>{mount == null ? "Weapon" : mountToString(mount)}</h2>
        <div className="weapon-detail-summary">
          {group.count} x {describeGroupGuns({ ...group, guns })}
        </div>
        {mount != null && canBeBattery(mount) && (
          <label className="weapon-detail-modifier weapon-detail-battery">
            <input
              type="checkbox"
              checked={group.battery ?? false}
              onChange={() => onChange({ ...group, battery: !(group.battery ?? false) })}
            />
            Fire as batteries: one gunner and one target per battery, each mount rolling its own
            attack (Imperial Navy p. 113)
          </label>
        )}

        {guns.map((gun, gunIndex) => (
          <div className="weapon-detail-gun" key={"detail-gun-" + gunIndex}>
            <div className="weapon-detail-gun-head">
              {size > 1 && (
                <span className="weapon-detail-gun-label">
                  Gun {gunIndex + 1}
                </span>
              )}
              <select
                className="select-dropdown control-input"
                aria-label={"Gun " + (gunIndex + 1) + " weapon"}
                value={gun.kind}
                onChange={(event) => setGunKind(gunIndex, event.target.value as WeaponType)}
              >
                {!WEAPON_KINDS.includes(gun.kind) && (
                  <option value={gun.kind}>{weaponKindLabel(gun.kind)}</option>
                )}
                {WEAPON_KINDS.map((kind) => {
                  const legal = isLegalPairing(kind, mount);
                  return (
                    <option key={kind} value={kind} disabled={!legal}>
                      {legal
                        ? weaponKindLabel(kind)
                        : `${weaponKindLabel(kind)} — needs ${legalMountsLabel(kind)}`}
                    </option>
                  );
                })}
              </select>
            </div>
            <div className="weapon-detail-modifiers">
              {WEAPON_MODIFIERS.map((modifier) => (
                <label
                  className={
                    "weapon-detail-modifier" +
                    (modifier.inert ? " weapon-detail-modifier-inert" : "")
                  }
                  key={"mod-" + gunIndex + "-" + modifier.kind}
                >
                  <input
                    type="checkbox"
                    checked={(gun.modifiers ?? []).includes(modifier.kind)}
                    onChange={() => toggleModifier(gunIndex, modifier.kind)}
                  />
                  {modifier.label}
                </label>
              ))}
            </div>
          </div>
        ))}

        <button
          className="control-input control-button blue-button"
          onClick={onClose}
        >
          Done
        </button>
      </div>
    </div>
  );
};

/** Sentinel value for the weapon dropdown's entry that opens the detail editor. */
const CUSTOMIZE_OPTION = "__customize__";

const ShipDesignDetails = (render: {
  content: React.ReactNode;
  activeAnchor: Element | null;
}) => {
  const designs = useAppSelector((state) => state.server.templates);
  const design = useMemo(() => {
    // The tooltip's content is the design's name.
    if (typeof render.content !== "string" || !designs[render.content]) {
      return null;
    }
    return designs[render.content];
  }, [designs, render.content]);
  // By mount, however the design splits them into batteries: "200 Triple
  // Beam Turrets in 13 batteries".
  const compressed = useMemo(() => armament(design?.weapons ?? null, design?.tl ?? 0), [design]);
  const describeWeapon = useMemo(
    () => (line: ArmamentLine) => {
      const [quant, suffix] = line.mounts === 1 ? ["a", ""] : [line.mounts, "s"];
      const batteries =
        line.batteries === 0 ? "" : ` in ${line.batteries} batter${line.batteries === 1 ? "y" : "ies"}`;
      return `${quant} ${line.name}${suffix}${batteries}`;
    },
    [],
  );

  const weaponDesc: string[] = useMemo(() => {
    if (compressed.length === 0) {
      return ["This ship is unarmed."];
    } else if (compressed.length === 1) {
      return ["Weapons are ", describeWeapon(compressed[0])];
    } else {
      const preamble = compressed
        .slice(0, -1)
        .map((...[weapon]) => describeWeapon(weapon) + ", ");
      return ["Weapons are "].concat(preamble, [
        "and " + describeWeapon(compressed[compressed.length - 1]),
      ]);
    }
  }, [compressed, describeWeapon]);

  const munitions = design == null ? "" : describeStock(fullStock(design));

  if (render.content == null) {
    return <></>;
  }
  if (design == null) {
    return <>Select a ship design.</>;
  }

  return (
    <>
      <h3>{design.name}</h3>
      <div className="ship-design-description-tooltip">
        {design.displacement} tons with {design.hull} hull points
        {hullPointsOptions(design.displacement).includes(design.hull)
          ? ""
          : ` (High Guard's formula gives ${hullPointsOptions(design.displacement)[0]} plain)`}{" "}
        and {design.armor} armor.&nbsp;
        {design.power} power back {design.maneuver}G thrust and jump{" "}
        {design.jump}. {weaponDesc}.
        {munitions !== "" ? ` Carries ${munitions}.` : ""}
        {describeFacilities(design) !== "" ? ` Carries craft: ${describeFacilities(design)}.` : ""}
        {design.cost_mcr != null ? ` Price ${formatMcr(design.cost_mcr)}.` : " Price not recorded."}
      </div>
    </>
  );
};

// Both `role` and `source` are optional and free-form on the server side, so
// designs missing either still need a home in the picker.
const UNSPECIFIED = "Other";
const ALL_SOURCES = "All";

const byDisplacementThenName = (
  a: ShipDesignTemplate,
  b: ShipDesignTemplate,
) =>
  a.displacement > b.displacement
    ? 1
    : a.displacement < b.displacement
      ? -1
      : a.name.localeCompare(b.name);

// Alphabetical, with the catch-all bucket pinned last.
const byGroupLabel = (a: string, b: string) =>
  a === UNSPECIFIED ? 1 : b === UNSPECIFIED ? -1 : a.localeCompare(b);

function ShipDesignList(args: {
  shipDesignName: string;
  setShipDesignName: (designName: string) => void;
  shipDesigns: ShipDesignTemplates;
}) {
  const [source, setSource] = useState(ALL_SOURCES);

  const selectRef = useRef<HTMLSelectElement>(null);
  useEffect(() => {
    if (selectRef.current != null) {
      selectRef.current.value =
        (args.shipDesignName && args.shipDesignName) || "";
    }
  }, [args.shipDesignName]);

  const handleDesignListSelectChange = useCallback(
    (event: React.ChangeEvent<HTMLSelectElement>) => {
      const value = event.target.value;
      args.setShipDesignName(value);
    },
    [args],
  );

  const handleSourceChange = useCallback(
    (event: React.ChangeEvent<HTMLSelectElement>) =>
      setSource(event.target.value),
    [setSource],
  );

  // Every distinct source in the library, derived from the data itself.
  const sources = useMemo(
    () =>
      Array.from(
        new Set(
          Object.values(args.shipDesigns).map(
            (design) => design.source || UNSPECIFIED,
          ),
        ),
      ).sort(byGroupLabel),
    [args.shipDesigns],
  );

  // Designs matching the source filter, bucketed by role for <optgroup>.
  const groups = useMemo(() => {
    const buckets = Object.values(args.shipDesigns)
      .filter(
        (design) =>
          source === ALL_SOURCES || (design.source || UNSPECIFIED) === source,
      )
      .reduce(
        (accumulator, design) => {
          const role = design.role || UNSPECIFIED;
          accumulator[role] = (accumulator[role] || []).concat(design);
          return accumulator;
        },
        {} as { [role: string]: ShipDesignTemplate[] },
      );

    return Object.keys(buckets)
      .sort(byGroupLabel)
      .map((role) => ({
        role,
        designs: buckets[role].sort(byDisplacementThenName),
      }));
  }, [args.shipDesigns, source]);

  const visible = useMemo(
    () =>
      groups.reduce<ShipDesignTemplate[]>(
        (all, group) => all.concat(group.designs),
        [],
      ),
    [groups],
  );

  // The filter can hide whatever is currently selected; move the selection to
  // the first design still on offer so the form never submits a hidden design.
  useEffect(() => {
    if (
      visible.length > 0 &&
      !visible.some((design) => design.name === args.shipDesignName)
    ) {
      args.setShipDesignName(visible[0].name);
    }
  }, [visible, args]);

  const ciCircle = useMemo(
    () => <CiCircleQuestion className="info-icon" />,
    [],
  );

  return (
    <>
      {/* Source and Design share one grid so their dropdowns line up on the
          same left edge; a per-row flex would size each label to its own text
          and stagger them. */}
      <div className="design-picker" data-tutorial="builder-ship-design">
        <div className="control-label">Source</div>
        <select
          className="select-dropdown control-name-input control-input"
          name="ship_source_choice"
          value={source}
          onChange={handleSourceChange}
        >
          <option key="all-ship_source" value={ALL_SOURCES}>
            {ALL_SOURCES}
          </option>
          {sources.map((name) => (
            <option key={name + "-ship_source"} value={name}>
              {name}
            </option>
          ))}
        </select>
        <div className="control-label label-with-tooltip">
          Design
          {ciCircle}
        </div>
        <select
          className="select-dropdown control-name-input control-input"
          name="ship_list_choice"
          ref={selectRef}
          defaultValue={args.shipDesignName || ""}
          onChange={handleDesignListSelectChange}
          data-tooltip-id={args.shipDesignName + "ship-description-tip"}
          data-tooltip-content={args.shipDesignName}
          data-tooltip-delay-show={700}
        >
          {groups.map((group) => (
            <optgroup key={group.role + "-ship_role"} label={group.role}>
              {group.designs.map((design) => (
                <option
                  key={design.name + "-ship_list"}
                  value={design.name}
                >{`${design.name} (${design.displacement}${design.cost_mcr != null ? `, ${formatMcr(design.cost_mcr)}` : ""})`}</option>
              ))}
            </optgroup>
          ))}
        </select>
      </div>
      <Tooltip
        id={args.shipDesignName + "ship-description-tip"}
        className="console-tip"
        render={ShipDesignDetails}
      />
      <Tooltip
        id="design-tooltip"
        className="console-tip"
        anchorSelect=".info-icon"
        content="Select the design of the ship you wish to add to the scenario."
      />
    </>
  );
}
