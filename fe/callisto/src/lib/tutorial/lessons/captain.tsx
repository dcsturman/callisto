import * as React from "react";
import { RoundButton } from "components/tutorial/RoundButton";
import { findShipIn, Lesson, roundPlayed } from "lib/tutorial/lesson";

export const captain: Lesson = {
  id: "captain",
  title: "The captain",
  summary: "Leadership: rolling to inspire the crew, and choosing whose work to boost.",
  scenario: "tutorial-7-captain.json",
  steps: [
    {
      id: "intro",
      title: "Command",
      body: (
        <p>
          The captain does not fly, shoot or fix anything. Each round they roll <b>Leadership</b>, and a good roll
          lets them inspire some of the crew: a +1 on that crew member&apos;s roll this round.
        </p>
      ),
    },
    {
      id: "choose-ship",
      title: "Take Killer",
      target: ["ship-menu"],
      body: <p>Killer&apos;s captain has Leadership 4.</p>,
      task: (
        <>
          Choose <em>Killer</em> from the Ship menu.
        </>
      ),
      done: (now) => now.ui.computerShipName === "Killer",
    },
    {
      id: "evade",
      title: "Something to inspire",
      target: ["pilot-evade"],
      body: (
        <p>
          A captain boosts the crew&apos;s orders, so first give the crew one. <b>Evade</b> spends thrust on
          jinking, which makes Killer harder to hit by the pilot&apos;s skill.
        </p>
      ),
      task: (
        <>
          Set <b>Evade</b> to 1 in the Pilot card.
        </>
      ),
      done: (now) => (findShipIn(now.entities, "Killer")?.dodge_thrust ?? 0) > 0,
    },
    {
      id: "roll",
      title: "Roll Leadership",
      target: ["leadership-button"],
      body: (
        <p>
          The roll is 2D plus Leadership, less 8: the result is how many orders the captain can inspire this round.
          It can be none.
        </p>
      ),
      task: (
        <>
          Press <b>Leadership</b> in the Captain card.
        </>
      ),
      done: (now) => findShipIn(now.entities, "Killer")?.leadership_rolled === true,
    },
    {
      id: "boost",
      title: "Inspire the pilot",
      target: ["leadership-result", "boost-checkbox"],
      body: (
        <p>
          Every order that rolls has a box under <b>Leadership +1</b> in the Actions list. Tick up to as many as the
          captain inspired, and each gets DM+1; the first ones ticked count.
        </p>
      ),
      task: (
        <>
          Tick the <b>Leadership +1</b> box on the Evade line. (If the roll inspired nothing, there is nothing to tick:
          Skip, and try again another round.)
        </>
      ),
      done: (now) =>
        (now.actions["Killer"]?.leadershipCheck?.boosts ?? []).some((boost) => boost.kind === "Evade") ||
        (findShipIn(now.entities, "Killer")?.leadership_rolled === true &&
          (findShipIn(now.entities, "Killer")?.leadership_points ?? 0) <= 0),
    },
    {
      id: "round",
      title: "Play it out",
      target: ["next-round"],
      body: <p>The results include a Leadership line: who the captain inspired.</p>,
      task: (
        <>
          Press <RoundButton />.
        </>
      ),
      done: roundPlayed,
    },
    {
      id: "computer",
      title: "The ship's computer",
      target: ["computer-board"],
      body: (
        <p>
          The captain also runs the ship&apos;s <b>Computer</b>, at the bottom of their card: which programs it
          runs, from Evade and Fire Control to Jump Control. They serve every station, so they are the
          captain&apos;s call. Lesson 8 goes through it.
        </p>
      ),
    },
    {
      id: "more",
      title: "When the ship needs it",
      body: (
        <>
          <p>
            Two more things can turn up in the Captain card. A ship with a <b>frozen watch</b>, spare crew in low
            berths, has a <b>Revive</b> control to replace crew lost to criticals: reviving them is the
            captain&apos;s action for the round, in place of Leadership, and they are at their posts the next.
          </p>
          <p>
            A carrier&apos;s captain also gets the <b>Flight Deck</b>: the craft aboard, the tubes and berths, and
            which craft to launch. Launching is a captain&apos;s order; landing is the craft&apos;s pilot&apos;s.
          </p>
        </>
      ),
    },
    {
      id: "done",
      title: "In command",
      body: (
        <p>
          Roll every round, and put the boosts where they count most: the gunner&apos;s big shot, the
          engineer&apos;s repair, the pilot when the missiles come in. Next: the ship&apos;s computer, and leaving the fight altogether.
        </p>
      ),
    },
  ],
};
