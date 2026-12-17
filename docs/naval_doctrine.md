# Naval doctrine: findings

Working notes toward a training manual for naval officers at an imagined
Imperial command school, drawn from fights in Callisto. Each finding says what
we saw, the evidence, and whether it rests on the rules as written (RAW) or on
one of Callisto's own rulings. Append as things turn up; reorganise later.

Status marks: **Finding** (seen and explained), **Open** (needs runs or
numbers), **Superseded** (kept for the record).

---

## Armour decides what can hurt you at all

**Finding.** Armour is subtracted from a hit's damage *before* any damage
multiple (High Guard 2022 FAQ errata, "Screens (page 40)": "calculate the
damage of the opposing weapon, subtract Armour, and apply the Damage
Multiple"). A weapon whose dice cannot beat the target's armour does nothing,
however large its multiple: a large particle bay (about 21 a hit, ×100)
against armour 30 is 0 × 100.

- **At capital scale:** in two Keelhaven runs (2026-10-29) the Hadrian battle
  rider's armour 30 stopped every laser, every fusion and particle turret
  battery, and about 1,300 missiles: "189 of 192 hit, 0 damage".
- **At the smallest scale:** a heavy fighter has armour 15, and its weapons are
  a 4D missile (average 14) and a beam laser turret. Heavy fighters can barely
  hurt each other.
- **Doctrine:** before any engagement, ask which of your weapons can damage
  which of theirs. Mass of fire is worthless below the armour line.
- **RAW.**

## Mesons are the capital-killer

**Finding.** Meson weapons ignore armour (High Guard). A 3× meson spinal
averages about 67 before the multiple, so about 67,000 damage, against the
Hadrian's 27,500 hull. Particle spinals lose 3% of their damage per point of
armour (90% against armour 30); railgun spinals 2% per point beyond AP 20.

- **Doctrine:** against heavily armoured ships, fleet striking power is the
  number of meson spinals (and meson bays) you can bring to bear. The meson
  screen is the defence that matters, and it is weak against a spinal.
- **RAW** (HG pp. 35–36).

## Screens act after the damage multiple, one attack each

**Finding.** Callisto first applied screens before the multiple, which made the
Hadrian immune to spinals: a 74-point meson hit was screened to 0 before the
×1,000 was ever applied. The 2022 errata puts screens after the multiple, and
each screen's gunner angles it against one attack a round. Nine meson screens
take a few thousand off a spinal hit of tens of thousands.

- **Doctrine:** screens blunt bay fire; they do not save a capital ship from a
  spinal hit.
- **RAW** (HG 2022 FAQ p. 2). The Callisto bug is being fixed (2026-10-29);
  Keelhaven results from before the fix are void.

## Stealth is a raider's tool

**Finding.** Stealth hides a ship only until she fires, and fleet actions are
decided by sustained fire. It matters for raiders and pickets, not lines of
battle. (From the orders-design study, see `docs/fleet_control_plan.md`.)

- **RAW**, with Callisto's detection model.

## Missiles must overwhelm point defence

**Finding.** In Fighter Screen, a cruiser firing missiles one target at a time
lost 78% of them to point defence. Sharing missiles side-wide and massing them
into packages that saturate the defence won 126 games to 68 against the old
behaviour (`docs/fleet_control_plan.md`, phase 0).

- **Doctrine:** mass missiles against one target, or don't fire them. They are
  excellent against fighters, which carry no point defence.
- **Callisto AI finding** under RAW point defence.

## Missile salvos: per-missile rolls are about a third weaker than RAW

**Finding** (2026-10-29). RAW salvo damage is (4D − armour) × Effect, with
Effect capped at the missiles left, and the single attack roll gets DM+1 per
missile in the salvo (CRB p. 173). Callisto rolls each missile separately (the
user's ruling, 2026-10-29): each needs 8+ on its own, and each hit does 4D −
armour. Armour is paid per missile in both, so neither lets missiles beat armour
a single missile cannot. But the per-missile DM is what separates them.

Simulated, 40,000 salvos a cell: standard 4D missiles, Smart at equal TL (DM+1,
CRB p. 79), no dodge, point defence or jamming. Mean damage of one salvo:

| Salvo | Armour 0: RAW / ours | Armour 5 | Armour 10 | Armour 15 |
|---|---|---|---|---|
| 1 | 8.2 / 8.2 | 5.2 / 5.3 | 2.5 / 2.4 | 0.5 / 0.5 |
| 2 | 18.2 / 16.4 | 11.7 / 10.5 | 5.4 / 4.9 | 1.2 / 1.1 |
| 4 | 42.7 / 32.6 | 27.5 / 21.0 | 12.8 / 9.8 | 2.9 / 2.2 |
| 6 | 70.2 / 48.9 | 45.2 / 31.5 | 21.1 / 14.7 | 4.7 / 3.2 |
| 8 | 98.5 / 65.3 | 63.4 / 42.1 | 29.5 / 19.6 | 6.5 / 4.3 |
| 12 | 154.3 / 97.9 | 99.5 / 63.0 | 46.3 / 29.4 | 10.3 / 6.5 |

- **Ours is 0.63–0.70 of RAW for salvos of 6 or more, at every armour value.**
  A lone missile is the same either way.
- **Why:** under RAW, DM+1 per missile makes the Effect of a big salvo close to
  its size, so nearly every missile counts. Per missile, each needs 8+ on 2D+1:
  58%.
- **Ours is steadier.** RAW's single roll is all or nothing: against armour 10
  a salvo of 12 does nothing 16% of the time and ranges widely (s.d. 35 against
  ours 11). Against armour 15 a RAW salvo of 12 does damage only 34% of the
  time, ours 93%, for less damage on average.
- **Doctrine:** under either rule, salvo size raises hit chance or damage, and
  armour sets the ceiling. Callisto's missiles are a third weaker than the
  book's against everything; that affects every missile-armed design and the
  missile-versus-gun balance.
- **Callisto ruling**, not RAW, and **kept** (user, 2026-10-29). The user's
  view: a hit chance that rises with salvo size has no physical basis, and
  per-missile rolls make more sense. The 126–68 Fighter Screen result and the
  missile planner were measured under this rule.
- **If it is ever revisited:** the user's idea is that each missile attacking
  one target in a round gets DM+1 more than the one before it, so a salvo
  saturates the target's defences as it arrives.
- **Offsetting factor (user):** Callisto's missiles fly as real objects at
  Thrust 10, so they reach their targets quickly and, ammunition aside, more
  missiles meet a target in a given time. **Open:** RAW also gives salvos
  Thrust 10 but times their flight by HG's Missile Flight table; measuring
  Callisto's flight times against that table would show how large the
  advantage is.

## The faster side chooses the range

**Finding.** A ship's thrust is shared between moving and dodging. A slower side
does best holding still and dodging, letting the enemy come to it. (From the
orders-design study; it is in the admiral's prompt.)

- **RAW**, with Callisto's no-facing ruling (Companion p. 169).

## Capital designs have probably never been fought

**Open.** High Guard's capital ships were built and costed by the construction
rules. Fleet fights at this scale are close to unplayable at a table, so
Callisto may be the first real test of them. Keelhaven's first runs suggest the
Hadrian is near-immune to anything without a meson. Separate three causes
before changing anything: a Callisto bug, the book's numbers, or the scenario.
Tune scenarios first; change RAW only by deliberate decision.

## Line ships fire their spinals every round

**Finding.** High Guard suggests high-efficiency batteries "to allow a spinal
weapon to be charged over time" (HG p. 34). None of Keelhaven's four capitals
needs them. By their printed Power Requirements, each can drive at full thrust,
run screens and sensors, and fire every weapon including the spinal, every
round, with the jump drive idle:

| Ship | Plant | Basic + M-drive + sensors + weapons + screens | Spare |
|---|---|---|---|
| Hadrian | 48,000 | 10,000 + 30,000 + 22 + 6,305 + 450 = 46,777 | 1,223 |
| Jaellemo | 43,740 | 6,500 + 30,000 + 308 + 3,325 + 450 = 40,583 | 3,157 |
| Wind | 78,000 | 15,000 + 45,000 + 22 + 7,340 + 450 = 67,812 | 10,188 |
| Valiant | 24,000 | 6,000 + 15,000 + 22 + 2,015 + 180 = 23,217 | 783 |

- **Doctrine:** a line ship's spinal is an every-round weapon. A plant hit
  changes that: with little spare, losing Power forces a choice between thrust
  and the spinal.
- **Open:** a ship built small around an oversized spinal (batteries instead of
  plant) would fire every few rounds. Callisto does not model high-efficiency
  batteries; none of the shipped designs uses them.
- **RAW** (printed Power Requirements, HG pp. 238, 247, 255, 266).

## Capital fights are decided by the first spinal exchange

**Finding.** Keelhaven, re-run with the errata's screens (seed 1, 30 rounds,
2026-10-29). Event logs: `scr-close-ev.jsonl`, `scr-net-ev.jsonl`.

- **Heuristic commanders both sides:** four of the five capitals died in three
  rounds (10–12), almost entirely to spinals: the Valiant *Intrepid* to two
  Red spinals (67,000 and 44,000); the Hadrian *Cleon* to the *Dauntless*
  (21,880) and *Sirocco* (72,440), her screens taking 120 and 560; the
  Jaellemo and the Wind traded spinals and both died. 7 spinal hits in all. No
  winner by round 30: Red kept 5.5% of its hull, Blue 22.7%.
- **Network commanders both sides:** the *Dauntless*'s 1× spinal alone killed
  both Red capitals, two hits each. The *Cleon* fired her spinal once and
  missed. Red lost 77 ships, Blue 12 (98% of its hull left), yet still no
  winner by round 30.
- **The Hadrian:** in both runs only spinals hurt her; armour 30 absorbed
  everything else.
- **Doctrine:** a capital-ship action is a duel of spinal mounts that is over in
  two or three rounds once ranges close. Screens are a rounding error against a
  spinal. Everything else in the fleet matters for what it can do before and
  after that exchange, and against the other side's small ships.
- **Caveats:** one seed each. The network was never trained on capital ships
  (retraining comes after carriers), so its run says more about the untrained
  AI than about doctrine. It also commanded only the first 20 ships of each
  side by name, leaving the rest idle -- the *Cleon* among them -- until
  large sides were played a squadron at a time (2026-10-30). "No winner" with Blue at 98% suggests the scenario's
  end conditions need a look.
- **RAW**, with Callisto's per-missile salvos and batteries.

## Spread radiation fire, then close

**Finding** (2026-10-30). In Gazelle Duel (12 Gazelles a side: particle beam
barbettes and beam laser turrets, hull 160, armour 3) the network trained
with capital ships (side-cap-1) beat its predecessor, side-20-9, 39 games of
40 from both seats, where side-20-9 against itself splits evenly. It won by a
two-phase tactic neither side was taught:

- **Rounds 1–6, spread the particle fire.** Particle beams carry the
  Radiation trait: a ship's crew takes DM −1 on every check for each 10% of
  her hull lost to radiation (HG p. 31). side-cap-1 fired at 6–7 enemy ships
  a round, side-20-9 at about 4. By rounds 7–9 the ships facing side-cap-1
  were at DM −2.8 to −3.3 on every check, against −1.1 when side-20-9
  fought itself. side-20-9's hit rate fell from 26% to 8%; side-cap-1's held
  at 28–32%. Losses were even until round 9.
- **From round 6, close to Short.** The beam lasers join in and the range
  penalty goes from −4 to 0. side-cap-1 then hit 61–70% of its shots against
  4–8% from the degraded crews, and side-20-9 lost one or two ships a round
  until it was gone.

- **Why spreading beats concentrating here:** at about 28% to hit, each DM
  costs less hit chance than the one before (28% → 17% → 8% → 3%). DM −2 on
  two ships takes away more hits than −4 on one.
- **Doctrine:** against crews without radiation shielding, spread particle
  fire to wear down every enemy gun crew, then close for the kill. This is
  the one exception to "concentrate fire": a ship destroyed stops firing, but
  a crew at DM −3 has nearly stopped already, and more of them have.
- **For ship design:** radiation shielding (DM −1 per 40% instead of 10%)
  takes most of the force out of this.
- **RAW** (HG p. 31; `callisto/FAQ.md`), found by self-play, not taught.

---

## Ship design: rules of thumb

Short rules for designing warships that the core rules do not make obvious.
Each is marked **Finding** (borne out in play) or **Open** (worked from the
rules, not yet tested in a fight).

1. **Screens come by the hundred: about 110 per multiple of the enemy meson
   spinal** (**Finding**). Screens act after the ×1,000, so each one shaves
   only a sliver off a spinal hit. It takes about 110 per multiple to take a
   third off, and about 150 for half. They are light next to the spinal but
   hungry for power, and every one wants a gunner each round. That many
   gunners is a ship's company in itself, so automation such as Virtual
   Gunner or Screen Optimiser is usually the efficient way to crew them.
2. **Buy the biggest computer you can** (**Open**). On a capital ship,
   software stands in for crew, and crew is what costs tonnage, power and
   money. A big computer lets the captain choose what runs each fight:
   screens against a meson ship, fire control against everything else.
3. **Missile ships must run Launch Solution** (**Finding**). A salvo gets no
   help from gunner skill or fire control, so Launch Solution is the only
   thing that makes missiles more accurate. On a ship that relies on missiles
   it can decide the fight. Leave Bandwidth for it.
4. **Secondaries must reach the fight** (**Open**). Capital fights are decided
   at Long range, so a bay that only reaches Short rarely fires. The large
   fusion bay is the best secondary against armour once you can build it
   (TL12). Below that, the large railgun bay is the best you have; the small
   and medium railgun bays never get close enough.
5. **Point defence batteries beat repulsor bays against missiles** (**Open**).
   A battery is light, automatic and needs no gunner; a repulsor is heavy,
   power hungry, and stops nothing when its gunner fails the check. Each
   repulsor bay also arrives no earlier than the battery that outperforms it.
   Torpedoes are the exception: point defence is halved against them and a
   repulsor is not, so against a torpedo-heavy enemy a medium repulsor bay
   edges ahead per hardpoint. Even then it is several times the tonnage and
   power of a battery, so it pays only where hardpoints, not tonnage or power,
   are what runs out. The medium bay is the only repulsor worth considering:
   the small bay does half as much on the same hardpoint, and the large bay
   only as much as five small bays on five hardpoints.
6. **Sand is dead weight on armour 15+** (**Open**, to revisit). Written when
   sand stopped only lasers, which cannot hurt that armour anyway. Sand now
   meets particle beams and fusion and plasma guns too, and a barbette's
   Damage Multiple triples what a cloud takes off, so this needs re-testing.
7. **On a capital ship, lasers and missiles are for small craft** (**Open**).
   Use pulse lasers, not beam: they reach further and hit harder. Missile
   turrets carry far more missiles per ton than bays, but use far more
   hardpoints and gunners.
8. **Size batteries by job** (**Open**). A battery engages one target, so
   anti-fighter mounts go in small batteries (about 5) to engage many targets
   at once; anti-capital weapons go in large ones. Batteries also cut the
   gunner count sharply.
9. **Fit radiation shielding on any warship that will face particle beams**
   (**Finding**). It costs about 3% of a capital ship's price and takes no
   tonnage, power or hardpoints, so the book fits it to every capital ship.
   Smaller warships go without it, and they are the ones worn down by spread
   particle fire (see "Spread radiation fire, then close"). It does nothing
   against mesons.
