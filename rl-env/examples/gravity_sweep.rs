//! Every scenario as gravity will play it: `cargo run --release --example
//! gravity_sweep -- <scenario files...>`. Prints each ship near a body, how
//! hard it pulls against her drive, and whether her plan as written flies her
//! into it within five turns.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::iter_over_hash_type)]

use callisto::entity::{Entities, Entity, G};
use callisto::gravity::GravityReport;

fn main() {
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(
      callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
        .await
        .unwrap(),
    );
  });
  for path in std::env::args().skip(1) {
    let world = runtime.block_on(Entities::load_from_file_with_ship_templates(
      &path,
      callisto::ship::get_ship_templates_snapshot(),
    ));
    let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
    let world = match world {
      Ok(world) => world,
      Err(e) => {
        println!("{name}: LOAD FAILED {e}");
        continue;
      }
    };
    let bodies = world.bodies_now();
    for ship in world.ships.values() {
      let ship = ship.read().unwrap();
      let thrust = f64::from(ship.max_acceleration()) * G;
      let report = GravityReport::at(&bodies, ship.get_position(), (thrust > 0.0).then_some(thrust));
      let crash = ship.crash_turn(&bodies, 5);
      if report.is_none() && crash.is_none() {
        continue;
      }
      let (body, height, pull, drive) = report.map_or((String::new(), 0.0, 0.0, 0.0), |r| {
        (r.body.clone(), r.height / 1000.0, r.pull, r.thrust)
      });
      let flag = if crash.is_some() {
        "CRASH"
      } else if pull > drive {
        "FALLING"
      } else if pull > drive / 2.0 {
        "heavy"
      } else {
        ""
      };
      println!(
        "{name}: {} {body} {height:.0} km up, pull {pull:.2} G vs drive {drive:.0} G {flag} {}",
        ship.get_name(),
        crash.map_or(String::new(), |(turn, body)| format!("into {body} on turn {turn}"))
      );
    }
  }
}
