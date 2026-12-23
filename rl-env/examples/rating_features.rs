//! Every design's fighting particulars, one JSON line each, for fitting the
//! generator's strength rating offline against fight outcomes.
//!
//! ```text
//! cargo run --release --example rating_features > features.jsonl
//! ```

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used)]

use callisto::combat::small_craft_dm;
use callisto::ship::{Salvo, WeaponMount, WeaponType};
use callisto::software::SoftwareKind;
use serde_json::json;

fn main() {
  tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .unwrap()
    .block_on(async {
      callisto::ship::replace_ship_templates(
        callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
          .await
          .unwrap(),
      );
    });
  let designs = callisto::ship::get_ship_templates_snapshot();
  let mut names: Vec<&String> = designs.keys().collect();
  names.sort();
  for name in names {
    let design = &designs[name];
    let evade = design
      .software
      .iter()
      .filter(|software| software.kind == SoftwareKind::Evade)
      .map(|software| software.level)
      .max()
      .unwrap_or(0);
    let weapons: Vec<_> = design
      .weapons
      .iter()
      .flat_map(|weapon| {
        weapon.kinds().into_iter().filter_map(move |kind| {
          let profile = kind.profile(&weapon.mount)?;
          let guns = weapon.guns.iter().filter(|gun| gun.kind == kind).count();
          let salvo = match profile.salvo {
            Some(Salvo::PerGun) => Some(guns),
            Some(Salvo::Fixed(size)) => Some(usize::from(size)),
            None => None,
          };
          let mount = match weapon.mount {
            WeaponMount::Turret => "turret".to_string(),
            WeaponMount::Barbette => "barbette".to_string(),
            WeaponMount::Bay(size) => format!("bay-{size:?}").to_lowercase(),
            WeaponMount::Spinal { .. } => "spinal".to_string(),
            WeaponMount::FixedMount => "fixed".to_string(),
            WeaponMount::Battery(grade) => format!("battery-{grade}"),
          };
          let pd_lasers = if matches!(weapon.mount, WeaponMount::Turret) {
            weapon.guns.iter().filter(|gun| gun.kind.is_laser()).count()
          } else {
            0
          };
          Some(json!({
            "kind": String::from(&kind), "mount": mount, "count": weapon.count, "guns": guns,
            "dice": profile.damage_dice, "hit_mod": profile.hit_mod, "ap": profile.ap,
            "max_range": profile.max_range.map(|range| range as u8), "salvo": salvo,
            "use_multiple": profile.use_multiple, "ion": profile.ion, "bombardment": profile.bombardment,
            "armour_percent": profile.armour_percent,
            "pd": matches!(kind, WeaponType::PointDefense) || pd_lasers > 0, "pd_lasers": pd_lasers,
            "sand": matches!(kind, WeaponType::Sand),
          }))
        })
      })
      .collect();
    println!(
      "{}",
      json!({
        "name": design.name, "tons": design.displacement, "hull": design.hull, "armor": design.armor,
        "tl": design.tl, "thrust": design.maneuver, "evade": evade,
        "small_dm": small_craft_dm(design.displacement), "cost": design.cost_mcr, "role": design.role,
        "weapons": weapons,
      })
    );
  }
}
