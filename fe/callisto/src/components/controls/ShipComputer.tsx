import * as React from "react";
import {useMemo, useState} from "react";
import {Ship} from "lib/entities";
import {landsOn} from "lib/plan";
import {CollisionLine, GravityLine, LandingLine} from "components/controls/GravityLine";
import {Helm} from "components/controls/Helm";

import {setCrewActions, setSafeties, setShipEmissions} from "lib/serverManager";
import {isUndetected, sameSide} from "lib/contacts";
import {SensorState, SensorAction, newSensorState} from "components/controls/Actions";

import {useAppSelector, useAppDispatch} from "state/hooks";
import {entitiesSelector, templatesSelector} from "state/serverSlice";
import {usableThrust} from "lib/power";
import {shipWeapons} from "lib/shipDesignTemplates";
import {setSensorAction} from "state/actionsSlice";

/** The pilot's station: what gravity costs her, their own actions, and the helm. */
type PilotStationProps = {
  ship: Ship;
};

export const PilotStation: React.FC<PilotStationProps> = ({ship}) => {
  const entities = useAppSelector(entitiesSelector);
  // What the planets' pull costs her, as the server works it out.
  const gravity = entities.gravity?.[ship.name];
  // A crash her plan is heading for, as the server works it out.
  const collision = entities.collisions?.[ship.name];

  // The dodge and the assist both come out of the Thrust she can make now,
  // which can be less than her drive's own.
  const templates = useAppSelector(templatesSelector);
  const {usable, shortage} = usableThrust(ship, templates[ship.design], shipWeapons(ship, templates));
  // What was asked for beyond that, until the pilot asks for something else.
  const [refused, setRefused] = useState<number | null>(null);

  function handleCrewActionChange(dodge: number, assist: boolean) {
    const asked = dodge + (assist ? 1 : 0);
    if (asked > usable) {
      setRefused(asked);
      return;
    }
    setRefused(null);
    setCrewActions(ship.name, dodge, assist);
  }

  return (
    <div className="pilot-station">
      {ship.landed != null ? (
        <LandingLine landed={ship.landed.body} />
      ) : (
        <>
          {gravity && <GravityLine report={gravity} />}
          {landsOn(ship.plan) != null && <LandingLine landing={landsOn(ship.plan)} />}
        </>
      )}
      {collision && <CollisionLine warning={collision} safetiesOff={ship.safeties_off === true} />}
      <div className="pilot-actions-row" data-tutorial="pilot-evade">
        <label className="control-label">Evade</label>
        <input
          className="control-input"
          type="text"
          value={ship.dodge_thrust.toString()}
          onChange={(event) => handleCrewActionChange(Number(event.target.value), ship.assist_gunners)}
        />
        <label className="control-label">Assist Gunner</label>
        <input
          type="checkbox"
          checked={ship.assist_gunners}
          onChange={() => handleCrewActionChange(ship.dodge_thrust, !ship.assist_gunners)}
        />
        <label
          className="control-label"
          title="With the safeties on, the flight computer will not fly a course into a planet, and takes the helm to avoid one.">
          Safeties
        </label>
        <input
          type="checkbox"
          aria-label="Safeties"
          checked={!ship.safeties_off}
          onChange={() => setSafeties(ship.name, !ship.safeties_off)}
        />
      </div>
      {refused != null && refused > usable ? (
        <p className="thrust-limit" role="alert">
          That takes {refused}G and she can make {usable}G{shortage == null ? "" : `: ${shortage}`}. Assist Gunner takes 1G.
        </p>
      ) : (
        shortage != null && (
          <p className="thrust-limit">
            {usable}G this round: {shortage}.
          </p>
        )
      )}
      <Helm ship={ship} />
    </div>
  );
};

function sensorActionToString(action: SensorState): string {
  switch (action.action) {
    case SensorAction.None:
      return "none";
    case SensorAction.JamMissiles:
      return "jam-missiles";
    case SensorAction.BreakSensorLock:
      return "bsl-" + action.target;
    case SensorAction.SensorLock:
      return "sl-" + action.target;
    case SensorAction.JamComms:
      return "jc-" + action.target;
  }
}

interface SensorActionChooserProps {
  ship: Ship;
  /**
   * Which operator this chooser is for, by their place in the crew. A ship
   * with several gets one chooser each, and each of them acts in the round.
   */
  operator?: number;
}

export const SensorActionChooser: React.FC<SensorActionChooserProps> = ({ship, operator = 0}) => {
  const actions = useAppSelector((state) => state.actions);
  const entities = useAppSelector(entitiesSelector);
  // Breaking a lock is electronic warfare against a ship that holds one on
  // *us* -- the "Eyes on us" list, not our own locks -- and it is the only
  // kind the server accepts.
  const lockedBy = useMemo(
    () =>
      entities.ships
        .filter((other) => (other.sensor_locks ?? []).includes(ship.name))
        .map((other) => other.name),
    [entities.ships, ship.name],
  );
  const computerShipName = useAppSelector((state) => state.ui.computerShipName);
  const dispatch = useAppDispatch();

  const currentSensor = useMemo(() => {
    if (!computerShipName || !actions[computerShipName]) {
      return newSensorState(SensorAction.None, "");
    }
    return actions[computerShipName].sensors[operator] || newSensorState(SensorAction.None, "");
  }, [actions, computerShipName, operator]);

  function handleSensorActionChange(event: React.ChangeEvent<HTMLSelectElement>) {
    const value = event.target.value;
    if (value === "none") {
      dispatch(
        setSensorAction({
          shipName: ship.name,
          operator,
          action: newSensorState(SensorAction.None, "")})
      );
      return;
    } else if (value === "jam-missiles") {
      dispatch(
        setSensorAction({
          shipName: ship.name,
          operator,
          action: newSensorState(SensorAction.JamMissiles, "")})
      );
    } else if (value.startsWith("bsl-")) {
      dispatch(
        setSensorAction({
          shipName: ship.name,
          operator,
          action: newSensorState(SensorAction.BreakSensorLock, value.substring(4)),
        })
      );
    } else if (value.startsWith("sl-")) {
      dispatch(
        setSensorAction({
          shipName: ship.name,
          operator,
          action: newSensorState(SensorAction.SensorLock, value.substring(3)),
        })
      );
    } else if (value.startsWith("jc-")) {
      dispatch(
        setSensorAction({
          shipName: ship.name,
          operator,
          action: newSensorState(SensorAction.JamComms, value.substring(3)),
        })
      );
    }
  }

  // Absent means running normally, which is how ships built before emissions
  // existed arrive.
  const activeSensors = ship.active_sensors !== false;
  // Defaults off, so absent means silent.
  const transmitting = ship.transmitting === true;
  const handoff = ship.handoff_sensors === true;

  return (
    <div className="control-label" data-tutorial="sensor-orders">
      <div className="emissions-row" data-tutorial="sensor-emissions-toggles">
        <label className="emissions-toggle" title="Active radar/lidar. Running dark keeps the contacts you already hold but acquires nothing new, drops your sensor locks, and stops handing opponents DM+2 to find you.">
          <input
            type="checkbox"
            checked={activeSensors}
            onChange={(event) =>
              setShipEmissions(ship.name, event.target.checked, undefined)
            }
          />
          Active
        </label>
        <label
          className={
            handoff ? "emissions-toggle emissions-toggle-locked" : "emissions-toggle"
          }
          title={
            handoff
              ? "Held on while sensor hand-off is running: a ship cannot share its contacts in silence."
              : "Transponder and radio comms. The largest signal a ship gives off: DM+6 to anyone hunting it. A ship meant to be lurking runs silent."
          }>
          <input
            type="checkbox"
            checked={transmitting}
            disabled={handoff}
            onChange={(event) =>
              setShipEmissions(ship.name, undefined, event.target.checked)
            }
          />
          Transmit
        </label>
        <label
          className="emissions-toggle"
          title="Share sensor contacts with the rest of this ship's team. Automatic once on -- it needs no action -- but it costs a point of computer Bandwidth at each end, breaks beyond Distant, and forces the transponder on.">
          <input
            type="checkbox"
            checked={handoff}
            onChange={(event) =>
              setShipEmissions(
                ship.name,
                undefined,
                undefined,
                event.target.checked,
              )
            }
          />
          Hand-off
        </label>
      </div>
      <select
        className="sensor-action-select control-input "
        data-tutorial="sensor-action"
        value={sensorActionToString(currentSensor)}
        onChange={handleSensorActionChange}>
        <option value="none"></option>
        <option value="jam-missiles">Jam Missiles</option>
        {lockedBy.map((s) => (
          <option key={s + "-break-sensor-lock"} value={"bsl-" + s}>
            {"Break Sensor Lock: " + s}
          </option>
        ))}

        {/* Both lists are limited to ships this one has a sensor contact on.
            Nothing can be done to a ship that has not been detected, so
            offering it and having the order refused later is just a trap. */}
        {entities.ships
          .filter(
            (target) =>
              target.name !== ship.name &&
              !sameSide(ship, target) &&
              !isUndetected(ship, target) &&
              !ship.sensor_locks.includes(target.name),
          )
          .map((target) => (
            <option
              key={target.name + "-sensor-lock"}
              value={"sl-" + target.name}
              /* A lock is deliberate, continuous illumination, which a ship
                 running dark is by definition not doing (High Guard p. 77).
                 The server refuses it either way; offering it and having the
                 order rejected at end of turn is just a trap. */
              disabled={!activeSensors}>
              {"Sensor Lock: " + target.name}
              {activeSensors ? "" : " \u2014 running dark"}
            </option>
          ))}

        {entities.ships
          .filter(
            (target) =>
              target.name !== ship.name &&
              !sameSide(ship, target) &&
              !isUndetected(ship, target),
          )
          .map((target) => (
            <option key={target.name + "-jam-comms"} value={"jc-" + target.name}>
              {"Jam Comms: " + target.name}
            </option>
          ))}
      </select>
      {ship.sensor_locks.length > 0 && (
        <p className="plan-accel-text" data-tutorial="sensor-locks">
          Locks:{" "}
          {entities.ships.find((s) => ship.name === s.name)?.sensor_locks.join(", ")}
          {/* Running dark costs the locks when the round runs, not before:
              turning Active back on in time keeps them. */}
          {!activeSensors && " (lost when the round runs, unless Active is back on)"}
        </p>
      )}
    </div>
  );
};
