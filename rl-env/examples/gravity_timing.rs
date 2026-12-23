//! How long the world takes to send and to play a round, by scenario:
//! `cargo run --release --example gravity_timing -- <scenario files...>`.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used)]

use std::time::Instant;

use callisto::entity::Entities;

static LINES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Count;
impl std::io::Write for Count {
  // A handful of log lines: no need for a crate to count them.
  #[allow(clippy::naive_bytecount)]
  fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
    LINES.fetch_add(
      buf.iter().filter(|b| **b == b'\n').count(),
      std::sync::atomic::Ordering::Relaxed,
    );
    Ok(buf.len())
  }
  fn flush(&mut self) -> std::io::Result<()> {
    Ok(())
  }
}

fn lines() -> usize {
  LINES.swap(0, std::sync::atomic::Ordering::Relaxed)
}

fn main() {
  if std::env::var("PRINT_LOGS").is_ok() {
    tracing_subscriber::fmt()
      .with_env_filter(tracing_subscriber::EnvFilter::new("debug,gomez=warn"))
      .with_writer(std::io::stderr)
      .init();
  } else if std::env::var("COUNT_LOGS").is_ok() {
    tracing_subscriber::fmt()
      .with_env_filter(tracing_subscriber::EnvFilter::new("debug,gomez=warn"))
      .with_writer(|| Count)
      .init();
  }
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(
      callisto::ship::load_ship_templates_from_dir("../callisto/ship_templates")
        .await
        .unwrap(),
    );
  });
  for path in std::env::args().skip(1) {
    let mut world = runtime
      .block_on(Entities::load_from_file_with_ship_templates(
        &path,
        callisto::ship::get_ship_templates_snapshot(),
      ))
      .unwrap();
    let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
    lines();
    let clock = Instant::now();
    let sent = serde_json::to_string(&world).unwrap();
    let send = clock.elapsed();
    let send_lines = lines();
    let mut rng = <rand::rngs::SmallRng as rand::SeedableRng>::seed_from_u64(1);
    let clock = Instant::now();
    let snapshot: std::collections::HashMap<String, callisto::ship::Ship> = world
      .ships
      .iter()
      .map(|(name, ship)| (name.clone(), ship.read().unwrap().clone()))
      .collect();
    world.update_all(&snapshot, &callisto::action::BoostMap::default(), &mut rng);
    let round = clock.elapsed();
    let round_lines = lines();
    println!(
      "{name:40} ships {:3} planets {:2}  send {:8.1} ms ({} KB, {send_lines} log lines)  round {:8.1} ms ({round_lines} log lines)",
      world.ships.len(),
      world.planets.len(),
      send.as_secs_f64() * 1e3,
      sent.len() / 1024,
      round.as_secs_f64() * 1e3
    );
  }
}
