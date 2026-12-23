//! How varied the generated training fights are:
//! `cargo run --release --example generator_stats -- <kind> [fights]`
//! with `<kind>` one of skirmish, capital, carrier, fleet, battle, dogfight,
//! escort, strike.
//!
//! Draws that many fights (5,000 unless told) and prints how many were
//! different, how often each design flew, how big and how even the sides
//! were, and how far apart they opened.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashSet};

use callisto::entity::Entity;
use callisto::ship::{Goal, Ship, Team};
use callisto_rl::generate::{generate, Kind};
use cgmath::InnerSpace;

fn share(count: usize, of: usize) -> f64 {
  100.0 * count as f64 / of.max(1) as f64
}

/// The value `percent` of the sorted `values` fall under.
fn quantile(values: &[f64], percent: usize) -> f64 {
  values[(values.len() - 1) * percent / 100]
}

#[allow(clippy::too_many_lines)]
fn main() {
  let mut args = std::env::args().skip(1);
  let kind = args.next().unwrap_or_else(|| "skirmish".to_string());
  let kind = Kind::parse(&format!("gen:{kind}")).unwrap_or_else(|| panic!("no kind of fight called {kind}"));
  let fights: u64 = args.next().map_or(5_000, |n| n.parse().expect("a number of fights"));
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(
      callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
        .await
        .unwrap(),
    );
  });
  let designs = callisto::ship::get_ship_templates_snapshot();

  let mut matchups = HashSet::new();
  let mut line_ups = HashSet::new();
  let mut flown: BTreeMap<String, usize> = BTreeMap::new();
  let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
  let mut squadrons: BTreeMap<usize, usize> = BTreeMap::new();
  let mut tons: BTreeMap<&str, usize> = BTreeMap::new();
  let (mut ships_seen, mut holds, mut aboard) = (0, 0, 0);
  let (mut price_ratios, mut hull_ratios, mut apart) = (Vec::new(), Vec::new(), Vec::new());
  for seed in 0..fights {
    let world = generate(kind, seed, &designs);
    // The ships on the plot and, after each carrier, the craft aboard her.
    let on_plot: Vec<_> = world.ships.values().map(|ship| ship.read().unwrap().clone()).collect();
    aboard += on_plot.iter().map(|ship| ship.embarked.len()).sum::<usize>();
    let ships: Vec<Ship> = on_plot
      .iter()
      .flat_map(|ship| std::iter::once(ship).chain(&ship.embarked))
      .cloned()
      .collect();
    let side = |team| -> Vec<&Ship> { ships.iter().filter(|ship| ship.team == Some(team)).collect() };
    let (blue, red) = (side(Team::Blue), side(Team::Red));
    let line_up = |side: &[&Ship]| {
      let mut names: Vec<&str> = side.iter().map(|ship| ship.design.name.as_str()).collect();
      names.sort_unstable();
      names.join("+")
    };
    matchups.insert(format!("{} | {}", line_up(&blue), line_up(&red)));
    for side in [&blue, &red] {
      line_ups.insert(line_up(side));
      *sizes.entry(side.len()).or_default() += 1;
      let named: HashSet<_> = side.iter().filter_map(|ship| ship.squadron.as_deref()).collect();
      *squadrons.entry(named.len()).or_default() += 1;
      for ship in side {
        *flown.entry(ship.design.name.clone()).or_default() += 1;
        let band = match ship.design.displacement {
          0..100 => "under 100 t",
          100..1_000 => "100-999 t",
          1_000..5_000 => "1,000-4,999 t",
          5_000..20_000 => "5,000-19,999 t",
          _ => "20,000 t and over",
        };
        *tons.entry(band).or_default() += 1;
        ships_seen += 1;
      }
    }
    holds += usize::from(red.iter().any(|ship| ship.goal == Some(Goal::Hold)));
    let price = |side: &[&Ship]| -> f64 {
      side
        .iter()
        .map(|ship| {
          ship
            .design
            .cost_mcr
            .unwrap_or_else(|| f64::from(ship.design.displacement) * 0.25)
        })
        .sum()
    };
    let hull = |side: &[&Ship]| -> f64 { side.iter().map(|ship| f64::from(ship.design.hull)).sum() };
    price_ratios.push(price(&red) / price(&blue));
    hull_ratios.push(hull(&red) / hull(&blue));
    let middle = |side: &[&Ship]| {
      side
        .iter()
        .map(|ship| ship.get_position())
        .fold(callisto::entity::Vec3::new(0.0, 0.0, 0.0), |sum, at| sum + at)
        / side.len() as f64
    };
    apart.push((middle(&blue) - middle(&red)).magnitude() / 1000.0);
  }

  let sides = 2 * fights as usize;
  println!("{} fights of {}", fights, kind.name());
  println!(
    "different matchups {} ({:.1}%), different line-ups for a side {}",
    matchups.len(),
    share(matchups.len(), fights as usize),
    line_ups.len()
  );
  println!(
    "ships a side: {}",
    sizes
      .iter()
      .map(|(size, count)| format!("{size}: {:.0}%", share(*count, sides)))
      .collect::<Vec<_>>()
      .join(", ")
  );
  println!(
    "squadrons a side: {}",
    squadrons
      .iter()
      .map(|(size, count)| format!("{size}: {:.0}%", share(*count, sides)))
      .collect::<Vec<_>>()
      .join(", ")
  );
  println!(
    "ships by size: {}",
    tons
      .iter()
      .map(|(band, count)| format!("{band} {:.0}%", share(*count, ships_seen)))
      .collect::<Vec<_>>()
      .join(", ")
  );
  println!(
    "craft aboard a carrier {:.0}% of ships; Red holds in {:.0}% of fights",
    share(aboard, ships_seen),
    share(holds, fights as usize)
  );
  for (what, values) in [
    ("Red's price over Blue's", &mut price_ratios),
    ("Red's hull over Blue's", &mut hull_ratios),
    ("opening distance, km", &mut apart),
  ] {
    values.sort_by(f64::total_cmp);
    println!(
      "{what}: 5% under {:.2}, a quarter under {:.2}, half under {:.2}, a quarter over {:.2}, 5% over {:.2}",
      quantile(values, 5),
      quantile(values, 25),
      quantile(values, 50),
      quantile(values, 75),
      quantile(values, 95)
    );
  }
  let mut by_count: Vec<_> = flown.iter().collect();
  by_count.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
  println!("{} designs flown, as a share of all ships:", by_count.len());
  for (design, count) in by_count {
    println!("  {:>5.1}%  {design}", share(*count, ships_seen));
  }
}
