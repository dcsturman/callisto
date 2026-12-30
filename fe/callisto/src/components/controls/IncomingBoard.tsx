import * as React from "react";
import {useMemo} from "react";

import {Ship} from "lib/entities";
import {missileCount} from "lib/missileCount";
import {vectorDistance} from "lib/Util";
import {roundsToImpact} from "lib/missileEta";
import {Warhead} from "lib/warheads";
import {WarheadTag} from "components/controls/WarheadTag";
import {useAppSelector} from "state/hooks";
import {entitiesSelector} from "state/serverSlice";

/**
 * Salvoes in flight at this ship -- how many, from whom, and how soon -- and
 * her own, in flight at others: how many at whom, and when they land.
 *
 * The guns that could fire at us are on the targets board above, beside the
 * ship they belong to, since "what can that ship do to me" is one question
 * and not two. This is the part that is already in the air.
 */
export function IncomingBoard(args: {ship: Ship}) {
  const entities = useAppSelector(entitiesSelector);

  const inbound = useMemo(
    () =>
      entities.missiles
        .filter((missile) => missile.target === args.ship.name)
        .map((missile) => ({
          name: missile.name,
          source: missile.source,
          warhead: missile.warhead ?? "Standard",
          // A salvo is one object with its missiles counted in it.
          count: missileCount(missile),
          distance: vectorDistance(missile.position, args.ship.position),
          // Thrust and all: see roundsToImpact. A salvo that will not arrive
          // within its horizon sorts last.
          rounds: roundsToImpact(missile, args.ship) ?? Infinity,
        })),
    [entities.missiles, args.ship]
  );

  // Ours in the air: by target, by type, then by the round they land.
  const outbound = useMemo(() => {
    const groups = new Map<string, {target: string; warhead: Warhead; rounds: number; count: number}>();
    entities.missiles
      .filter((missile) => missile.source === args.ship.name)
      .forEach((missile) => {
        const target = entities.ships.find((ship) => ship.name === missile.target);
        const rounds = target == null ? Infinity : (roundsToImpact(missile, target) ?? Infinity);
        const warhead = missile.warhead ?? "Standard";
        const key = `${missile.target}\u0000${rounds}\u0000${warhead}`;
        const group = groups.get(key) ?? {target: missile.target, warhead, rounds, count: 0};
        group.count += missileCount(missile);
        groups.set(key, group);
      });
    return [...groups.values()].sort((a, b) => a.rounds - b.rounds || a.target.localeCompare(b.target));
  }, [entities.missiles, entities.ships, args.ship.name]);

  // Each type is a line of its own: what to do about three nuclear missiles is
  // not what to do about three standard ones.
  const byRound = useMemo(() => {
    const groups = new Map<string, {rounds: number; warhead: Warhead; count: number; sources: Set<string>}>();
    for (const {rounds, warhead, count, source} of inbound) {
      const key = `${rounds}\u0000${warhead}`;
      const group = groups.get(key) ?? {rounds, warhead, count: 0, sources: new Set<string>()};
      group.count += count;
      group.sources.add(source);
      groups.set(key, group);
    }
    return [...groups.values()].sort((a, b) => a.rounds - b.rounds || a.warhead.localeCompare(b.warhead));
  }, [inbound]);
  // While every salvo is standard the type goes without saying.
  const nameInbound = byRound.some(({warhead}) => warhead !== "Standard");
  const nameOutbound = outbound.some(({warhead}) => warhead !== "Standard");

  return (
    <div className="incoming-board" data-tutorial="incoming">
      <h3 className="incoming-heading">Salvoes inbound</h3>
      {inbound.length === 0 ? (
        <p className="sensor-empty">Nothing inbound.</p>
      ) : (
        <ul className="incoming-rows">
          {byRound.map(({rounds, ...group}) => (
            <li key={`${rounds}-${group.warhead}`} className="incoming-row">
              <span className="incoming-count">{group.count}</span>
              {nameInbound && <WarheadTag warhead={group.warhead} />}
              <span className="incoming-from">from {[...group.sources].join(", ")}</span>
              <span className={rounds <= 1 ? "incoming-eta incoming-now" : "incoming-eta"}>
                {rounds <= 1 ? "this round" : rounds === Infinity ? "not closing" : `${rounds} rounds`}
              </span>
            </li>
          ))}
        </ul>
      )}
      {outbound.length > 0 && (
        <>
          <h3 className="incoming-heading">Ours in flight</h3>
          <ul className="incoming-rows">
            {outbound.map((group) => (
              <li key={`${group.target}-${group.rounds}-${group.warhead}`} className="incoming-row">
                <span className="incoming-count">{group.count}</span>
                {nameOutbound && <WarheadTag warhead={group.warhead} />}
                <span className="incoming-from">at {group.target}</span>
                <span className="incoming-eta">
                  {group.rounds <= 1 ? "this round" : group.rounds === Infinity ? "not closing" : `${group.rounds} rounds`}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

export default IncomingBoard;
