import * as React from "react";
import {accelerationOf} from "lib/plan";
import { moveCameraTo } from "lib/camera";
import { store } from "state/store";
import { useAppDispatch, useAppSelector } from "state/hooks";
import { entitiesSelector, templatesSelector } from "state/serverSlice";
import { setEntityToShow, setListAllies, setListEnemies } from "state/uiSlice";
import { Ship } from "lib/entities";
import { isUndetectedBy } from "lib/contacts";
import { useRangeOrigin, useViewer } from "lib/viewer";
import { CornerPanel } from "lib/CornerPanel";
import { POST_COLOUR, fromPost } from "lib/posts";
import { teamLabelColor } from "lib/teams";
import { bandName, formatKm, rangeBetween, RangeReading } from "lib/range";
import { aboardCount } from "lib/carriers";

/**
 * A colour per band, warm as the range closes. Distant is grey: nothing can be
 * held out there, so it reads as absent rather than as a band you are in.
 */
const BAND_COLORS: {[band: string]: string} = {
  Short: "#ff6b6b",
  Medium: "#ffa94d",
  Long: "#ffd43b",
  "Very Long": "#74c0fc",
  Distant: "#909296",
};

/** Which way the range moves over the round, as a mark beside the kilometres. */
const trend = (range: RangeReading): string =>
  formatKm(range.next) === formatKm(range.now) ? "" : range.next < range.now ? "\u25BE" : "\u25B4";

/**
 * The Ships list's filter: small Allies and Enemies checkboxes for its header.
 *
 * Allies are the ships on the viewer's side, their own included; every other
 * ship counts as an enemy, unaligned ones too. With no side to look from, the
 * boxes are there but cannot be used.
 */
function SideFilter({hasSide}: {hasSide: boolean}) {
  const dispatch = useAppDispatch();
  const allies = useAppSelector((state) => state.ui.listAllies ?? true);
  const enemies = useAppSelector((state) => state.ui.listEnemies ?? true);
  const why = hasSide ? undefined : "Open a ship first: allies and enemies are judged from her side";
  return (
    <span className="ship-summary-filter" title={why}>
      <label>
        <input
          type="checkbox"
          checked={allies || !hasSide}
          disabled={!hasSide}
          onChange={(event) => dispatch(setListAllies(event.target.checked))}
        />
        Allies
      </label>
      <label>
        <input
          type="checkbox"
          checked={enemies || !hasSide}
          disabled={!hasSide}
          onChange={(event) => dispatch(setListEnemies(event.target.checked))}
        />
        Enemies
      </label>
    </span>
  );
}

/**
 * The Ships list: one line a ship, with her name, hull as `current(max)`,
 * thrust in G and, when there is a ship to measure from, her range now and the
 * band the round ends in. Pointing at a line opens the same details as pointing
 * at the ship in the 3D view, which is where everything longer lives, and
 * double-clicking it moves the camera to her, as the Go button does.
 */
export function ShipSummary() {
  const dispatch = useAppDispatch();
  const entities = useAppSelector(entitiesSelector);
  const templates = useAppSelector(templatesSelector);
  // Gated against the ship the player has actually been given, not whichever
  // ship they happen to have open: a referee opening each ship in turn to give
  // orders still sees the whole board. The 3D view uses the same rule.
  // A fleet commander sees what any ship on their team has found.
  const viewer = useViewer();
  const rangeFrom = useRangeOrigin();
  const listAllies = useAppSelector((state) => state.ui.listAllies ?? true);
  const listEnemies = useAppSelector((state) => state.ui.listEnemies ?? true);

  // The plan the pilot is dialling in, if there is one, so the projected range
  // moves while a burn is being chosen rather than only after it is committed.
  // Only ever applied to the observer -- it is the one ship whose intentions
  // this client knows.
  const proposedPlan = useAppSelector((state) => state.ui.proposedPlan);

  // With nothing to measure from, the range columns are dropped rather than
  // filled with dashes.
  const showRangeColumn = rangeFrom != null;

  if (!entities.ships.length) {
    return null;
  }

  // Whose side allies and enemies are judged from: the commander's team, or
  // the ship being flown or open.
  const sideTeam = viewer != null && "team" in viewer ? viewer.team : (rangeFrom?.team ?? null);
  const hasSide = sideTeam != null || rangeFrom != null;
  const isAlly = (ship: Ship) =>
    sideTeam != null ? ship.team === sideTeam : ship.name === rangeFrom?.name;

  const rows = entities.ships
    .filter((ship) => !hasSide || (isAlly(ship) ? listAllies : listEnemies))
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((ship: Ship) => {
      const [ax, ay, az] = accelerationOf(ship.plan[0]);
      return {
        ship,
        max: templates[ship.design]?.hull ?? null,
        thrust: Math.sqrt(ax * ax + ay * ay + az * az),
        // Hull and thrust are exactly what a sensor contact would tell you --
        // thrust in G is the manoeuvre-drive DM on the detection table -- so a
        // ship you have no contact on shows its presence and nothing else.
        undetected: isUndetectedBy(viewer, ship, entities.ships),
        // A Hold ship's place relative to her post: whether she is holding.
        post: fromPost(entities, ship),
        aboard: aboardCount(ship),
        range:
          rangeFrom == null || rangeFrom.name === ship.name
            ? null
            : rangeBetween(rangeFrom, ship, proposedPlan?.plan),
      };
    });

  return (
    <CornerPanel
      id="ships-panel"
      title="Ships"
      className="ship-summary-window"
      tutorial="ships-panel"
      extra={<SideFilter hasSide={hasSide} />}>
      <ul
        className={
          showRangeColumn
            ? "ship-summary-rows ship-summary-rows-with-range"
            : "ship-summary-rows"
        }
        onMouseLeave={() => dispatch(setEntityToShow(null))}>
        {/* Naming the units once here is what lets the values below drop their
            "G" and "km" suffixes. */}
        <li className="ship-summary-row ship-summary-header" aria-hidden="true">
          <span className="ship-summary-name">
            {showRangeColumn && <span className="ship-summary-label">km from {rangeFrom.name}</span>}
          </span>
          <span className="ship-summary-hull">hull</span>
          <span className="ship-summary-thrust">thr</span>
          {showRangeColumn && (
            <>
              <span className="ship-summary-range">km</span>
              {/* The band is what the rules are written in: a gunner's DM and
                  a weapon's reach are per band, and a pilot dialling a burn
                  wants to know the band it ends in. */}
              <span className="ship-summary-band" title="The range band the round ends in">ends</span>
            </>
          )}
        </li>
        {rows.map(({ship, max, thrust, undetected, post, aboard, range}) => (
          <li
            key={ship.name}
            className={
              undetected
                ? "ship-summary-row ship-summary-row-undetected"
                : "ship-summary-row"
            }
            onMouseEnter={() => dispatch(setEntityToShow(ship))}
            // The camera is read when it is wanted: watching it would redraw
            // the whole list as the player flies about.
            onDoubleClick={() => moveCameraTo(store.getState().ui.cameraQuaternion, ship.position)}>
            <span
              className="ship-summary-name"
              style={{color: teamLabelColor(ship.team, {undetected})}}>
              <span className="ship-summary-label">{ship.name}</span>
              {/* Craft in her berths are not on the plot, so the count is
                  the only sign of them. */}
              {aboard > 0 && !undetected && (
                <span className="ship-summary-aboard" title={`${aboard} craft aboard, in her berths`}>
                  +{aboard}
                </span>
              )}
              {/* Not for a ship this player cannot see: where she is would
                  give her away. */}
              {post && !undetected && (
                <span
                  data-tutorial="post-readout"
                  className="ship-summary-post"
                  style={{color: POST_COLOUR}}
                  role="img"
                  aria-label={post.inside ? "at post" : "away from her post"}>
                  {post.inside ? "\u25C6" : "\u25C7"}
                </span>
              )}
            </span>
            <span className="ship-summary-hull">
              {undetected ? "?" : `${ship.current_hull}${max !== null ? `(${max})` : ""}`}
            </span>
            <span className="ship-summary-thrust">
              {undetected ? "?" : thrust.toFixed(1)}
            </span>
            {showRangeColumn && (
              <>
                <span className="ship-summary-range">
                  {/* Undetected reads "?" exactly as hull and thrust do; the
                      observer's own row has no range to itself. */}
                  {undetected ? "?" : range == null ? "\u2014" : formatKm(range.now)}
                  <span className="ship-summary-trend">
                    {undetected || range == null ? "" : trend(range)}
                  </span>
                </span>
                <span
                  className="ship-summary-band"
                  style={
                    undetected || range == null
                      ? undefined
                      : {color: BAND_COLORS[bandName(range.next)]}
                  }>
                  {undetected ? "?" : range == null ? "\u2014" : bandName(range.next)}
                </span>
              </>
            )}
          </li>
        ))}
      </ul>
      {rows.length === 0 && <p className="ship-summary-none">No ships to show with these boxes unticked.</p>}
    </CornerPanel>
  );
}

export default ShipSummary;
