import * as React from "react";
import {useMemo, useState} from "react";

import {Ship} from "lib/entities";
import {isUndetected} from "lib/contacts";
import {shooterOf} from "lib/pilotGuns";
import type {FireState} from "components/controls/Actions";
import {crewDm} from "lib/crewStrength";
import {attackingGuns, gunReaches} from "lib/gunnery";
import {bandName, rangeBetween} from "lib/range";
import {shipWeapons} from "lib/shipDesignTemplates";
import {Term, describeTerms, shotTerms, totalDm} from "lib/shotTerms";
import {isUniformWeapon, weaponKindLabel, weaponToString} from "lib/weapon";
import {chanceOf} from "lib/dice";
import {EMPTY_MAGAZINE, typesHeld} from "lib/magazine";
import {warheadLabel} from "lib/warheads";
import {useAppSelector} from "state/hooks";
import {entitiesSelector, templatesSelector} from "state/serverSlice";

/** One empty list for every ship with nothing queued, so the odds are not reworked each render. */
const NO_ORDERS: FireState = [];

/**
 * What each mount would roll against a chosen target, and how often that
 * lands.
 *
 * Assembles the same terms the server does -- gunner, weapon, range, lock,
 * the target's evasion -- so a gunner can tell a hopeless shot from a good
 * one before spending the mount on it. Hidden by default: some tables would
 * rather the dice stayed mysterious.
 */
export function ShotOdds(args: {ship: Ship}) {
  const entities = useAppSelector(entitiesSelector);
  const templates = useAppSelector(templatesSelector);
  const queued = useAppSelector((state) => state.actions[args.ship.name]?.fire) ?? NO_ORDERS;
  const [shown, setShown] = useState(false);
  const [targetName, setTargetName] = useState<string | null>(null);

  const targets = useMemo(
    () =>
      entities.ships.filter(
        (other) => other.name !== args.ship.name && !isUndetected(args.ship, other)
      ),
    [entities.ships, args.ship]
  );

  const target = useMemo(
    () => targets.find((other) => other.name === targetName) ?? targets[0] ?? null,
    [targets, targetName]
  );

  const rows = useMemo(() => {
    if (target == null) {
      return [];
    }
    const distance = rangeBetween(args.ship, target).now;
    const band = bandName(distance);
    const us = {ship: args.ship, design: templates[args.ship.design]};
    const them = {ship: target, design: templates[target.design]};
    const running = (ship: Ship, kind: string) =>
      ship.software_running?.find((software) => software.kind === kind)?.level ?? 0;
    // The defender's evasion: the pilot's dodge order, and Evade software,
    // which both subtract from every attack.
    const evasion: Term[] = [
      ["their pilot evading", target.dodge_thrust > 0 ? -(target.crew?.pilot ?? 0) : 0],
      ["their Evade software", -running(target, "Evade")],
    ];
    const crew = crewDm(args.ship, us.design);

    const weapons = shipWeapons(args.ship, templates);
    return weapons.flatMap((weapon, index) => {
      const shooter = shooterOf(args.ship, us.design, weapons, index, queued);
      // A row for each type a mixed turret could fire: they differ in reach and
      // in DM, and the gunner picks one.
      // A launcher has a row for each type of missile it holds, if any is not
      // standard: they differ in guidance.
      const guns = attackingGuns(weapon, us.design?.displacement).flatMap((gun) => {
        const types = gun.salvo ? typesHeld(args.ship.loaded?.[index] ?? EMPTY_MAGAZINE, gun.kind) : [];
        return types.length === 0 ? [gun] : types.map(({warhead}) => ({...gun, warhead}));
      });
      return guns.map((gun) => {
        const shot = shotTerms(gun, weapon.mount, us, them, distance);
        // Itemised the way the results log itemises an attack: a bare -1 is a
        // riddle, and the gunner's next question is always "why".
        // A salvo is not the gunner's shot. Launching makes no attack roll at
        // all: the missile rolls when it arrives, with its own guidance and an
        // Accurate or Inaccurate launcher's DM, but none of the gunner's skill
        // or the range it was thrown from. Showing the gunner's skill on that
        // row would say a rack hits like a gun, which it does not.
        const terms: Term[] = [
          ...(gun.salvo
            ? []
            : ([
                [shooter?.name ?? "gunner", shooter?.skill ?? 0],
                ["pilot firing", shooter?.dm ?? 0],
              ] satisfies Term[])),
          ["crew losses", crew.losses],
          ["radiation", crew.radiation],
          ...(shot ?? []),
          ...evasion,
          gun.salvo
            ? ["Launch Solution", running(args.ship, "LaunchSolution")]
            : ["Advanced Fire Control", running(args.ship, "AdvancedFireControl")],
        ];
        const dm = totalDm(terms);
        const name = weaponToString(weapon);
        const type = gun.warhead == null || gun.warhead === "Standard" ? "" : ` · ${warheadLabel(gun.warhead)}`;
        return {
          label: `${isUniformWeapon(weapon) ? name : `${name}: ${weaponKindLabel(gun.kind)}`}${type}`,
          manned: shooter != null,
          inReach: gunReaches(gun, band) && shot != null,
          tooSmall: shot == null,
          dm,
          why: describeTerms(terms, "No modifiers: a plain 2D against 8."),
          chance: chanceOf(dm),
        };
      });
    });
  }, [args.ship, queued, target, templates]);

  // Nothing to weigh with nothing to shoot at or with, and an offer to work
  // out the odds of no shot reads as a fault.
  if (target == null || rows.length === 0) {
    return null;
  }

  if (!shown) {
    return (
      <button type="button" className="odds-toggle" data-tutorial="shot-odds" onClick={() => setShown(true)}>
        Show shot odds
      </button>
    );
  }

  return (
    <div className="shot-odds" data-tutorial="shot-odds">
      <div className="odds-head">
        <select
          className="salvo-select"
          value={target?.name ?? ""}
          onChange={(event) => setTargetName(event.target.value)}>
          {targets.map((other) => (
            <option key={other.name} value={other.name}>
              {other.name}
            </option>
          ))}
        </select>
        <button type="button" className="odds-toggle" onClick={() => setShown(false)}>
          hide
        </button>
      </div>
      <ul className="odds-rows">
        {rows.map((row, index) => (
          <li key={index} className={row.manned && row.inReach ? "odds-row" : "odds-row odds-row-dead"}>
            <span className="odds-weapon">{row.label}</span>
            <span className="odds-dm" title={row.why}>
              {row.dm >= 0 ? "+" : ""}
              {row.dm}
            </span>
            <span
              className="odds-chance"
              title={
                row.manned && row.inReach
                  ? `2D ${row.dm >= 0 ? "+" : ""}${row.dm} against 8 lands ${row.chance} times in 100`
                  : undefined
              }>
              {!row.manned
                ? "unmanned"
                : row.tooSmall
                  ? "too small; stationary targets only"
                  : row.inReach
                    ? `${row.chance}%`
                    : "out of reach"}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

export default ShotOdds;
