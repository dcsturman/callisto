import * as React from "react";
import { WarheadTag } from "components/controls/WarheadTag";
import { munitionCount } from "lib/warheads";
import {gunnerySkills} from "lib/pilotGuns";
import {accelerationOf} from "lib/plan";
import { useEffect, useMemo, useCallback, useState } from "react";
import {
  SaveScenarioDialog,
} from "components/scenarios/SaveScenarioDialog";
import { SCENARIO_BUILDER_PREFIX } from "components/scenarios/ScenarioManager";
import { CornerPanel } from "lib/CornerPanel";
import { SideView } from "components/controls/SideView";
import { OpeningViewControl } from "components/controls/OpeningView";
import { ReservesPanel } from "components/controls/ReservesPanel";
import {
  applyColumns,
  applyScreenSize,
  ConsoleColumns,
  savedColumns,
  savedScreenSize,
  ScreenSize,
} from "lib/screenSize";
import { Accordion } from "lib/Accordion";
import { AddShip } from "./AddShip";
import { AddPlanet } from "./AddPlanet";
import { EntityList } from "./EntityList";
import { POSITION_SCALE } from "lib/universal";
import {
  Ship,
  Entity,
  Planet,
  Missile,
  findShip,
  availablePower,
  ShipSystem,
  stationsDown,
  SYSTEM_NAMES,
} from "lib/entities";
import { missileCount, missileKind } from "lib/missileCount";
import { isUndetectedBy } from "lib/contacts";
import { useRangeOrigin, useViewer } from "lib/viewer";
import { formatBands, formatKm, formatRange, rangeBetween } from "lib/range";
import { fromPost, POST_COLOUR } from "lib/posts";
import { usableThrust } from "lib/power";
import { shipWeapons } from "lib/shipDesignTemplates";
import { isReferee } from "lib/view";
import { SectionTag } from "components/controls/SectionTag";
import { FaUsers, FaExclamationTriangle } from "react-icons/fa";
import { ENGINEER_SKILLS } from "components/controls/CrewBuilder";
import { nextRound, setReady, setShipTeam } from "lib/serverManager";
import { Team, TEAMS, teamLabelColor } from "lib/teams";
import { squadronShips } from "lib/squadrons";
import { useSquadronsShown } from "lib/useSquadrons";
import { SquadronPicker } from "components/controls/SquadronPicker";
import { SquadronsPanel } from "components/controls/SquadronsPanel";
import { SquadronRoster } from "components/controls/SquadronRoster";
import { aboardSummary, describeFacilities } from "lib/carriers";
import { moveCameraTo } from "lib/camera";
import { EntitySelector, EntitySelectorType } from "lib/EntitySelector";
import { scaleVector, vectorToString } from "lib/Util";
import { NavigationPlan } from "./Helm";
import { ShipCommand } from "./ShipCommand";
import { HologramPanel } from "./HologramPanel";
import { workingStealth } from "lib/hologram";
import { clearCourse } from "lib/serverManager";
import { useAppSelector, useAppDispatch } from "state/hooks";
import { entitiesSelector, templatesSelector } from "state/serverSlice";
import { AppMode } from "state/tutorialSlice";
import {
  setComputerShipName,
  setShowRange,
  setGravityWells,
  setJumpDistance,
  setSquadronMarkers,
  setSquadrons,
} from "state/uiSlice";

function ShipList(args: {
  moveCamera: (
    cameraQuaternion: [number, number, number, number],
    ship: Ship,
  ) => void;
}) {
  const computerShipName = useAppSelector((state) => state.ui.computerShipName);
  const fleetTeam = useAppSelector((state) => state.user.fleetTeam);
  const squadron = useAppSelector((state) => state.user.squadron);
  const entities = useAppSelector(entitiesSelector);
  const dispatch = useAppDispatch();
  const squadronOnly = useMemo(
    () => (squadron == null ? null : squadronShips(entities.ships, squadron.team, squadron.name)),
    [squadron, entities.ships],
  );

  const computerShip = useMemo(() => {
    return findShip(entities, computerShipName);
  }, [computerShipName, entities]);

  const choiceHandler = useCallback(
    (ship: Entity | null) => {
      dispatch(setShowRange(null));
      dispatch(setComputerShipName(ship ? ship.name : null));
    },
    [dispatch],
  );

  const filter = useMemo(() => [EntitySelectorType.Ship], []);

  return (
    <div className="control-launch-div" data-tutorial="ship-menu">
      <h2 className="ship-list-label">Ship: </h2>
      <EntitySelector
        id="ship-list-dropdown"
        filter={filter}
        setChoice={choiceHandler}
        current={computerShip}
        // Fleet Command picks from its own team only, Squadron Command from
        // its squadron.
        onlyTeam={fleetTeam}
        onlyShips={squadronOnly}
      />
      <GoButton moveCamera={args.moveCamera} />
    </div>
  );
}

interface GoButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  moveCamera: (
    cameraQuaternion: [number, number, number, number],
    ship: Ship,
  ) => void;
}

export const GoButton: React.FC<GoButtonProps> = ({ moveCamera, ...props }) => {
  const cameraQuaternion = useAppSelector((state) => state.ui.cameraQuaternion);
  const computerShipName = useAppSelector((state) => state.ui.computerShipName);
  const entities = useAppSelector(entitiesSelector);

  const computerShip = useMemo(() => {
    return findShip(entities, computerShipName);
  }, [computerShipName, entities]);

  const clickHandler = useMemo(
    () => () => computerShip && moveCamera(cameraQuaternion, computerShip),
    [computerShip, cameraQuaternion, moveCamera],
  );

  return (
    <button
      className="control-input blue-button"
      {...props}
      onClick={clickHandler}
    >
      Go
    </button>
  );
};

function moveCameraToShip(
  cameraQuaternion: [number, number, number, number],
  computerShip: Ship,
) {
  moveCameraTo(cameraQuaternion, computerShip.position);
}

// Builder-mode panel: AddShip / AddPlanet plus a Save button at the bottom.
// Split out from Controls() so the save dialog state and the various
// joinedScenario-derived defaults only live here.
function ScenarioBuilderControls(args: {
  shipTemplates: Record<string, unknown>;
  entities: {
    metadata?: { name?: string; description?: string };
    filename?: string;
  };
}) {
  const joinedScenario = useAppSelector((state) => state.user.joinedScenario);
  const activeScenarios = useAppSelector((state) => state.server.activeScenarios);
  const scenarioTemplates = useAppSelector(
    (state) => state.server.scenarioTemplates,
  );
  const [saveOpen, setSaveOpen] = useState(false);
  const squadronsShown = useSquadronsShown();

  // Look up the template this builder session was loaded from, if any.
  // (filename, metadata) — both useful for prefilling the save dialog.
  const templateLookup = useMemo(() => {
    if (!joinedScenario) return null;
    const active = activeScenarios.find(([id]) => id === joinedScenario);
    if (!active || !active[1]) return null;
    const filename = active[1];
    const tmpl = scenarioTemplates.find(([fn]) => fn === filename);
    if (!tmpl) return null;
    return { filename, metadata: tmpl[1] };
  }, [joinedScenario, activeScenarios, scenarioTemplates]);

  // Filename default — entities.filename if the wire delivered it, else the
  // template filename from the picker tables, else strip the SCENARIO- prefix
  // off the builder session ID, else empty (user-typed-from-scratch). Always
  // strip the .json suffix; the backend re-appends it on save and the user
  // shouldn't have to think about the extension.
  const defaultFilename = useMemo(() => {
    const raw = args.entities.filename
      || templateLookup?.filename
      || (joinedScenario && joinedScenario.startsWith(SCENARIO_BUILDER_PREFIX)
        ? joinedScenario.slice(SCENARIO_BUILDER_PREFIX.length)
        : "");
    return raw.replace(/\.json$/i, "");
  }, [args.entities.filename, templateLookup, joinedScenario]);

  // Display name and description follow the same fallback chain as filename:
  // live entities, then template lookup, then empty. Use truthy checks so
  // empty strings on entities don't short-circuit before the template fallback.
  const defaultDisplayName = useMemo(() => {
    if (args.entities.metadata?.name) return args.entities.metadata.name;
    if (templateLookup?.metadata.name) return templateLookup.metadata.name;
    return "";
  }, [args.entities.metadata?.name, templateLookup]);

  const defaultDescription = useMemo(() => {
    if (args.entities.metadata?.description) return args.entities.metadata.description;
    if (templateLookup?.metadata.description) return templateLookup.metadata.description;
    return "";
  }, [args.entities.metadata?.description, templateLookup]);

  return (
    <div className="controls-pane" data-tutorial="builder-controls">
      <h1>Controls</h1>
      <hr />
      {Object.keys(args.shipTemplates).length > 0 && (
        <>
          <AddShip />
          <hr />
        </>
      )}
      <AddPlanet />
      <hr />
      <EntityList />
      <hr />
      {squadronsShown && (
        <>
          <SquadronsPanel />
          <hr />
        </>
      )}
      <button
        type="button"
        className="control-button blue-button save-scenario-anchor"
        data-tutorial="builder-save"
        onClick={() => setSaveOpen(true)}
      >
        Save Scenario
      </button>
      {saveOpen && (
        <SaveScenarioDialog
          initialName={defaultFilename}
          initialDisplayName={defaultDisplayName}
          initialDescription={defaultDescription}
          onClose={() => setSaveOpen(false)}
        />
      )}
    </div>
  );
}

/** "3" for one of them, "3/1" for a watch, "none" for an empty station. */
const listSkills = (skills: number[] | undefined): string =>
  skills == null || skills.length === 0 ? "none" : skills.join("/");

export function Controls() {
  const shipName = useAppSelector((state) => state.user.shipName);
  const roles = useAppSelector((state) => state.user.roles);
  // My own entry in the user list, to show whether I have readied up. The
  // server names players by the local part of their email, as it does for
  // everyone else in the list.
  const email = useAppSelector((state) => state.user.email);
  const users = useAppSelector((state) => state.server.users);
  const amReady = useMemo(() => {
    const me = email ? email.split("@")[0] : null;
    return users.some((user) => user.display_name === me && user.ready);
  }, [users, email]);

  const isScenarioBuilder = useAppSelector(
    (state) => state.tutorial.appMode === AppMode.ScenarioBuilder,
  );

  const computerShipName = useAppSelector((state) => state.ui.computerShipName);
  const entities = useAppSelector(entitiesSelector);
  const aiDeciding = [
    ...new Set(
      entities.ships
        .filter((ship) => ship.controller === "AI" && ship.ai_report?.status === "Deciding")
        .map((ship) => ship.team ?? ship.name),
    ),
  ].sort();
  const shipTemplates = useAppSelector((state) => state.server.templates);
  const showRange = useAppSelector((state) => state.ui.showRange);

  const dispatch = useAppDispatch();

  // If there's actually a ship name defined in the Role information, that supersedes
  // any other selection for the computerShip.
  useEffect(() => {
    if (shipName) {
      dispatch(setComputerShipName(shipName));
    }
  }, [shipName, dispatch]);

  // Taking Fleet Command lets go of any ship that is not the team's, and
  // Squadron Command of any that is not the squadron's.
  const fleetTeam = useAppSelector((state) => state.user.fleetTeam);
  const squadron = useAppSelector((state) => state.user.squadron);
  const squadronsShown = useSquadronsShown();
  useEffect(() => {
    const open = findShip(entities, computerShipName);
    const outside =
      open != null &&
      ((fleetTeam != null && open.team !== fleetTeam) ||
        (squadron != null && !squadronShips(entities.ships, squadron.team, squadron.name).includes(open.name)));
    if (outside) {
      dispatch(setComputerShipName(null));
    }
  }, [fleetTeam, squadron, computerShipName, entities, dispatch]);

  const [computerShip, computerShipDesign] = useMemo(() => {
    const computerShip = findShip(entities, computerShipName);
    const computerShipDesign = computerShip
      ? shipTemplates[computerShip.design]
      : null;
    return [computerShip, computerShipDesign];
  }, [computerShipName, entities, shipTemplates]);

  const thrust = useMemo(
    () =>
      computerShip == null
        ? null
        : usableThrust(computerShip, shipTemplates[computerShip.design], shipWeapons(computerShip, shipTemplates)),
    [computerShip, shipTemplates],
  );

  const stealthOff =
    computerShip != null &&
    computerShipDesign?.stealth != null &&
    workingStealth(computerShip, shipTemplates) == null;

  if (isScenarioBuilder) {
    return <ScenarioBuilderControls shipTemplates={shipTemplates} entities={entities} />;
  }

  return (
    // No heading of its own: the column is a stack of cards that each name
    // themselves, and "Controls" over the top of them labelled nothing the
    // reader could not see. The scenario builder keeps its heading, having
    // no cards to speak for it.
    <div className="controls-pane">
      {/* Referee only. General mode with a ship assigned is a player flying
          that ship with every station open, not the GM; that is the case that
          was leaking Add Ship. Same condition App.tsx uses for the reset. */}
      {isReferee(roles, shipName) && Object.keys(shipTemplates).length > 0 && (
        <>
          <AddShip />
          <hr />
        </>
      )}
      {/* The ships held back for later. Only a referee is sent any. */}
      {isReferee(roles, shipName) && (entities.reserves?.length ?? 0) > 0 && (
        <>
          <ReservesPanel />
          <hr />
        </>
      )}
      {/* Organising the fleet from the top down: the referee any team, a
          fleet commander their own. */}
      {squadronsShown && (isReferee(roles, shipName) || fleetTeam != null) && entities.ships.length > 0 && (
        <>
          {/* The fleet at a glance, a line a squadron; then the editor that
              makes the squadrons. */}
          <SquadronRoster onlyTeam={fleetTeam} />
          <hr />
          <SquadronsPanel onlyTeam={fleetTeam} />
          <hr />
        </>
      )}
      <Accordion id="ship-computer" title="Ship's Computer" initialOpen={true} tutorial="ship-dossier">
        {/* A squadron's commander sits aboard her flagship but may open any
            of the squadron's ships. */}
        {shipName == null || squadron != null ? (
          <ShipList moveCamera={moveCameraToShip} />
        ) : (
          <GoButton
            moveCamera={moveCameraToShip}
            style={{
              width: "100%",
              height: "24px",
              margin: "0px",
              padding: "0px",
            }}
          />
        )}
        {computerShip && computerShipDesign && (
          <>
            <div className="vital-stats-bloc">
              <div className="stats-bloc-entry">
                <h2>Design</h2>
                <pre className="plan-accel-text">{computerShip.design}</pre>
              </div>
              {/* Which side the ship is on belongs to the ship, not to any one
                  crew station, so it sits with the ship's other numbers where
                  every role can see and set it. */}
              <div className="stats-bloc-entry">
                <h2>Team</h2>
                <select
                  className="team-select"
                  value={computerShip.team ?? ""}
                  style={{ color: teamLabelColor(computerShip.team, {}) }}
                  title="Which side this ship is on. Teams are colour-coded in the view, always know where each other are, and will not fire on one another."
                  onChange={(event) =>
                    setShipTeam(
                      computerShip.name,
                      (event.target.value || null) as Team | null,
                    )
                  }
                >
                  <option value="">Unaligned</option>
                  {TEAMS.map((team) => (
                    <option key={team} value={team}>
                      {team}
                    </option>
                  ))}
                </select>
              </div>
              {squadronsShown && (
                <div className="stats-bloc-entry">
                  <h2>Squadron</h2>
                  <SquadronPicker ship={computerShip} />
                </div>
              )}
              <div className="stats-bloc-entry">
                <h2>Hull</h2>
                <pre className="plan-accel-text">{`${computerShip.current_hull}(${computerShipDesign.hull})`}</pre>
              </div>
              <div className="stats-bloc-entry">
                <h2>Armor</h2>
                <pre className="plan-accel-text">{`${computerShip.current_armor}(${computerShipDesign.armor})`}</pre>
              </div>
            </div>
            <div className="vital-stats-bloc">
              <div className="stats-bloc-entry">
                <h2>Man</h2>
                <pre
                  className="plan-accel-text"
                  title={thrust?.shortage == null ? undefined : `${thrust.usable}G this round: ${thrust.shortage}.`}>{`${thrust?.usable ?? computerShip.current_maneuver}(${computerShipDesign.maneuver + (computerShip.temporary_maneuver ?? 0)})`}</pre>
              </div>
              <div className="stats-bloc-entry">
                <h2>Jmp</h2>
                <pre className="plan-accel-text">{`${computerShip.current_jump}(${computerShipDesign.jump})`}</pre>
              </div>
              <div className="stats-bloc-entry">
                <h2>Power</h2>
                <pre className="plan-accel-text">{`${availablePower(computerShip)}(${computerShipDesign.power})`}</pre>
              </div>
              {!computerShipDesign.countermeasures &&
                !computerShipDesign.stealth && (
                  <div className="stats-bloc-entry">
                    <h2>Sensors</h2>
                    <pre className="plan-accel-text">
                      {computerShip.current_sensors}
                    </pre>
                  </div>
                )}
            </div>
            {(computerShipDesign.countermeasures ||
              computerShipDesign.stealth) && (
              <div className="vital-stats-bloc">
                <div className="stats-bloc-entry">
                  <h2>Sensors</h2>
                  <pre className="plan-accel-text">
                    {computerShip.current_sensors}
                  </pre>
                </div>
                <div className="stats-bloc-entry">
                  <h2>CM</h2>
                  <pre className="plan-accel-text">
                    {computerShipDesign.countermeasures || "None"}
                  </pre>
                </div>
                <div className="stats-bloc-entry">
                  <h2>Stealth</h2>
                  <pre
                    className="plan-accel-text"
                    title={stealthOff ? "The coating does nothing while the hologram runs" : undefined}>
                    {stealthOff ? "Off" : computerShipDesign.stealth || "None"}
                  </pre>
                </div>
              </div>
            )}
            <ShipCommand ship={computerShip} />
            <HologramPanel ship={computerShip} />
            {/* A carrier's deck in one line: her fittings, and what she has
                aboard, which the plot cannot show. */}
            {computerShip.flight_deck != null && (
              <p className="carrier-line" title={describeFacilities(computerShipDesign) || undefined}>
                Flight deck: {describeFacilities(computerShipDesign)}.{" "}
                {aboardSummary(computerShip) ?? "Nothing aboard"}
                {computerShip.pinned ? " · held still this round" : ""}
              </p>
            )}
            {computerShip.carrier != null && (
              <p className="carrier-line">Carrier: {computerShip.carrier}</p>
            )}
            <h2 className="control-form">Current Position (km)</h2>
            <div style={{ display: "flex", justifyContent: "space-between" }}>
              <pre className="plan-accel-text">
                {"(" +
                  (computerShip.position[0] / POSITION_SCALE).toFixed(0) +
                  ", " +
                  (computerShip.position[1] / POSITION_SCALE).toFixed(0) +
                  ", " +
                  (computerShip.position[2] / POSITION_SCALE).toFixed(0) +
                  ")"}
              </pre>
              <span>
                <input
                  id="show-range-checkbox"
                  type="checkbox"
                  // Checked only when the circles are around THIS ship. It
                  // used to read as "on" for any ship once toggled anywhere,
                  // so switching ships left the box ticked while the circles
                  // stayed around the previous one. Toggling on a different
                  // ship now re-targets rather than clears.
                  checked={showRange === computerShipName}
                  onChange={() => {
                    if (showRange !== computerShipName && computerShipName) {
                      dispatch(setShowRange(computerShipName));
                    } else {
                      dispatch(setShowRange(null));
                    }
                  }}
                />
                &nbsp;Ranges
              </span>
            </div>
            <h2 className="control-form">Current Velocity (m/s)</h2>
            <div style={{ display: "flex" }}>
              <pre className="plan-accel-text">
                {"(" +
                  computerShip.velocity[0].toFixed(0) +
                  ", " +
                  computerShip.velocity[1].toFixed(0) +
                  ", " +
                  computerShip.velocity[2].toFixed(0) +
                  ")"}
              </pre>
            </div>
            <div id="current-plan-heading">
              <h2 className="control-form">Current Plan (s @ G&apos;s)</h2>
              <NavigationPlan plan={computerShip.plan} holding={entities.gravity?.[computerShip.name]?.body} />
            </div>
            {((computerShip.crit_level &&
              computerShip.crit_level.some((c) => c > 0)) ||
              stationsDown(computerShip).length > 0) && (
                <div id="crits-display">
                  <SectionTag icon={<FaExclamationTriangle />}>Critical Hits</SectionTag>
                  <pre className="plan-accel-text">
                    {(() => {
                      const crits = (computerShip.crit_level ?? [])
                        .map((level, index) => {
                          if (level === 0) return null;
                          return `${SYSTEM_NAMES[index as ShipSystem]}: ${level}`;
                        })
                        .filter(Boolean);

                      // Two to a row is as many as the pane is wide enough for.
                      const rows = [];
                      for (let i = 0; i < crits.length; i += 2) {
                        rows.push(crits.slice(i, i + 2).join(", "));
                      }
                      // Stations that are out get their own line, since
                      // they are what stops the crew doing something.
                      const down = stationsDown(computerShip);
                      if (down.length > 0) {
                        rows.push(`Bridge stations: ${down.join(", ")}`);
                      }
                      return rows.join("\n");
                    })()}
                  </pre>
                </div>
              )}
            {/* Bottom of the box, one heading in the section-title style and
                one line in the body font. Gunners are one number each, in the
                order of the mounts they are at. */}
            <SectionTag icon={<FaUsers />}>Crew</SectionTag>
            {/* Sensor operators and engineers are listed one per person, in
                the order they sit in the crew, since the dropdowns that put
                one of them on a station name them by that position. */}
            <p className="crew-line">
              {[
                `Pilot - ${computerShip.crew.pilot}`,
                `Sensors - ${listSkills(computerShip.crew.sensors)}`,
                ...ENGINEER_SKILLS.map(
                  (skill) =>
                    `${skill.label} - ${listSkills(
                      (computerShip.crew.engineers ?? []).map((engineer) => engineer[skill.key] ?? 0),
                    )}`,
                ),
                `Leadership - ${computerShip.crew.leadership ?? 0}`,
                ...gunnerySkills(computerShip.crew, shipWeapons(computerShip, shipTemplates).length),
              ].join(",  ")}
            </p>
          </>
        )}
      </Accordion>
      <div className="round-counter" title="The round now being played" data-tutorial="round-counter">
        Round {entities.round ?? 1}
        {entities.metadata?.rounds != null && ` of ${entities.metadata.rounds}`}
      </div>
      {/* A model can take half a minute: without this the round just looks
          stuck. Which sides only, never what they are thinking. */}
      {aiDeciding.length > 0 && (
        <div className="ai-deciding" title="An AI side is choosing its orders for this round">
          AI deciding: {aiDeciding.join(", ")}
        </div>
      )}
      {/* The referee ends the round; everyone else says when their orders are
          in. Two people pressing Next Round ends the round before the rest of
          the table has finished giving theirs. */}
      {isReferee(roles, shipName) ? (
        <button
          className="control-input control-button blue-button button-next-round"
          data-tutorial="next-round"
          // Reset the computer and route on the next round.  If this gets any more complex move it into its
          // own function.
          onClick={() => {
            clearCourse();
            // Strip out the details on the weapons and provide an object with just
            // the name of each possible actor and the FireState they produced during the round.
            nextRound();
            //args.setComputerShip(null);
          }}
        >
          Next Round
        </button>
      ) : (
        <button
          className="control-input control-button blue-button button-next-round"
          data-tutorial="next-round"
          title={
            amReady
              ? "Take it back if you still have orders to give"
              : "Your orders are in. With a GM, they run the round; without one, it runs when every crew is ready."
          }
          onClick={() => setReady(!amReady)}
        >
          {amReady ? "Not Ready" : "Ready"}
        </button>
      )}
    </div>
  );
}

export function ViewControls() {
  const [screenSize, setScreenSize] = useState<ScreenSize>(savedScreenSize);
  const [columns, setColumns] = useState<ConsoleColumns>(savedColumns);
  const gravityWells = useAppSelector((state) => state.ui.gravityWells);
  const jumpDistance = useAppSelector((state) => state.ui.jumpDistance);
  const squadronMarkers = useAppSelector((state) => state.ui.squadronMarkers);
  const squadrons = useAppSelector((state) => state.ui.squadrons);
  const dispatch = useAppDispatch();

  return (
    <CornerPanel id="view-panel" title="View" className="view-controls-window" tutorial="view-panel">
      {/* Two columns: what the view draws on the left, how the console is
          laid out on the right. */}
      <div className="view-options">
        <label className="view-option">
          {" "}
          <input
            type="checkbox"
            role="switch"
            className="switch"
            checked={gravityWells}
            onChange={() => dispatch(setGravityWells(!gravityWells))}
          />{" "}
          Gravity Well
        </label>
        <label className="screen-size" title="Auto is compact on a laptop-sized screen and full on a big one">
          Size{" "}
          <select
            className="control-input"
            value={screenSize}
            onChange={(event) => {
              const size = event.target.value as ScreenSize;
              applyScreenSize(size);
              setScreenSize(size);
            }}>
            <option value="auto">Auto</option>
            <option value="compact">Compact</option>
            <option value="full">Full</option>
          </select>
        </label>
        <label className="view-option" data-tutorial="jump-limit-toggle">
          {" "}
          <input
            type="checkbox"
            role="switch"
            className="switch"
            checked={jumpDistance}
            onChange={() => dispatch(setJumpDistance(!jumpDistance))}
          />{" "}
          100 Diameter Limit
        </label>
        <label className="screen-size" title="How many columns the console uses; Auto fits as many as the screen has room for">
          Columns{" "}
          <select
            className="control-input"
            value={columns}
            onChange={(event) => {
              const chosen = event.target.value as ConsoleColumns;
              applyColumns(chosen);
              setColumns(chosen);
            }}>
            <option value="auto">Auto</option>
            <option value="1">1</option>
            <option value="2">2</option>
            <option value="3">3</option>
          </select>
        </label>
        <label
          className="view-option"
          title="Squadrons, for big fleets: the roster, the squadron editors, Squadron Command seats and the markers. Off hides them; any squadrons a scenario has are kept.">
          {" "}
          <input
            type="checkbox"
            role="switch"
            className="switch"
            checked={squadrons}
            onChange={() => dispatch(setSquadrons(!squadrons))}
          />{" "}
          Squadrons
        </label>
        {squadrons && (
          <label
            className="view-option view-sub-option"
            title="A squadron far from the camera draws as one marker with its name, instead of a label on every ship">
            {" "}
            <input
              type="checkbox"
              role="switch"
              className="switch"
              checked={squadronMarkers}
              onChange={() => dispatch(setSquadronMarkers(!squadronMarkers))}
            />{" "}
            Squadron Markers
          </label>
        )}
      </div>
      <SideView />
      <OpeningViewControl />
      {/* Collapsed by default: this is reference material, not a control, and
          the top-right corner has no room to spare. It exists at all because
          the flight keys were documented nowhere -- not in the tutorial, not
          in the README -- so the only way to find them was to read
          `FlyControls`. */}
      <Accordion
        className="camera-keys"
        title="Camera Keys"
        initialOpen={false}>
        <dl className="camera-key-list">
          <dt>
            <kbd>W</kbd> <kbd>S</kbd>
          </dt>
          <dd>forward / back</dd>
          <dt>
            <kbd>A</kbd> <kbd>D</kbd>
          </dt>
          <dd>left / right</dd>
          <dt>
            <kbd>R</kbd> <kbd>F</kbd>
          </dt>
          <dd>up / down</dd>
          <dt>
            <kbd>Q</kbd> <kbd>E</kbd>
          </dt>
          <dd>roll</dd>
          <dt>
            <kbd>&uarr;</kbd> <kbd>&darr;</kbd> <kbd>&larr;</kbd> <kbd>&rarr;</kbd>
          </dt>
          <dd>pitch / yaw</dd>
          <dt>
            <kbd>Shift</kbd>
          </dt>
          <dd>faster</dd>
          <dt>drag</dt>
          <dd>look</dd>
          <dt>
            <kbd>Shift</kbd> drag
          </dt>
          <dd>tick the ships in a box, for Squadrons (referee, fleet commander)</dd>
          <dt>
            <kbd>Tab</kbd>
          </dt>
          <dd>hide or show the panels</dd>
        </dl>
      </Accordion>
    </CornerPanel>
  );
}

/**
 * What the player is pointing at, in the 3D view or the Ships list: a ship's
 * class, hull, range, post, course and craft, or a planet or salvo's details.
 */
export function EntityInfoWindow(args: { entity: Entity }) {
  const viewer = useViewer();
  const entities = useAppSelector(entitiesSelector);
  const templates = useAppSelector(templatesSelector);
  const rangeFrom = useRangeOrigin();
  const proposedPlan = useAppSelector((state) => state.ui.proposedPlan);
  const ships = entities.ships;
  // The entity was captured when the pointer reached it, so a round played
  // since has moved the ship, or destroyed her.
  const ship = "plan" in args.entity ? ships.find((s) => s.name === args.entity.name) : null;
  if (ship === undefined) {
    return null;
  }
  const entity: Entity = ship ?? args.entity;
  // A ship nobody on this console has a contact on is a dot on the referee's
  // board, not something the sensors have told you about: no class, course,
  // drive or craft aboard.
  if (ship != null && isUndetectedBy(viewer, ship, ships)) {
    return (
      <div id="ship-info-window" className="ship-info-window">
        <h2 className="ship-info-title">{entity.name}</h2>
        <div className="ship-info-content">
          <p>No sensor contact: class, position, course and drive unknown.</p>
        </div>
      </div>
    );
  }

  let isPlanet = false;
  let radiusKm = 0;
  let design = "";

  // Test if its a Planet
  if ("radius" in entity) {
    isPlanet = true;
    radiusKm = (entity as Planet).radius / 1000.0;
  } else if (ship != null) {
    design = "(" + ship.design + " class)";
  }

  const range =
    ship == null || rangeFrom == null || rangeFrom.name === ship.name
      ? null
      : rangeBetween(rangeFrom, ship, proposedPlan?.plan);
  const post = ship == null ? null : fromPost(entities, ship);
  const maxHull = ship == null ? undefined : templates[ship.design]?.hull;

  return (
    <div id="ship-info-window" className="ship-info-window">
      <h2 className="ship-info-title">{entity.name + " " + design}</h2>
      <div className="ship-info-content">
        {ship != null && ship.current_hull != null && (
          <p>
            Hull: {ship.current_hull}
            {maxHull == null ? "" : ` of ${maxHull}`}
          </p>
        )}
        {range != null && (
          <p>
            Range from {rangeFrom?.name} (km): {formatRange(range)}, {formatBands(range)}
          </p>
        )}
        {post != null && (
          <p style={{color: POST_COLOUR}}>
            Post: {post.inside ? "at post" : `${formatKm(post.distance)} km out`}
          </p>
        )}
        <p>
          Position (km):{" "}
          {vectorToString(scaleVector(entity.position, 1e-3))}
        </p>
        <p>Velocity (m/s): {vectorToString(entity.velocity)}</p>
        {isPlanet ? (
          <p>Radius (km): {radiusKm}</p>
        ) : ship != null ? (
          <>
            <p> Acceleration (G): {vectorToString(accelerationOf(ship.plan[0]), 2)}</p>
            {aboardSummary(ship) != null && <p>Craft: {aboardSummary(ship)}</p>}
          </>
        ) : "source" in entity ? (
          <p>
            {munitionCount(missileCount(entity as Missile), missileKind(entity as Missile), undefined)},{" "}
            <WarheadTag warhead={(entity as Missile).warhead ?? "Standard"} />,{" "}
            from {(entity as Missile).source} at {(entity as Missile).target}
          </p>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
}

export default Controls;
