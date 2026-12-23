//! Find even generated fights for the training pool (see
//! `callisto_rl::calibrate`): each fight is played between a network and
//! itself, drawing its choices as in training, and the even ones are written
//! to the pool file, one entry a line, each kept as drawn (`gen:skirmish@17`).
//!
//! ```text
//! cargo run --release --bin calibrate -- --network ../ai-ships/networks/side.cside \
//!   --want 100 --tries 1000 --threads 10 --out pools/even.txt [--kinds skirmish,battle]
//! ```
//!
//! For each kind, seeds are tried from 0 up until `--want` even fights are
//! found or `--tries` seeds have been played. Every even fight is printed
//! with its tally as it is found, and the file is written, sorted, at the end.

// Existing code, not yet checked against docs/code_review_guide.md.
#![expect(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::string_slice)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use ai_ships::harness::play;
use callisto_rl::calibrate::{Tally, GAMES};
use callisto_rl::generate::{generate, Kind, FIXED_MARK};

const KINDS: [&str; 8] = [
  "skirmish", "battle", "capital", "carrier", "fleet", "dogfight", "escort", "strike",
];

struct Args {
  network: String,
  kinds: Vec<String>,
  want: usize,
  tries: u64,
  threads: usize,
  rounds: u32,
  designs: String,
  out: String,
}

fn args() -> Args {
  let mut args = Args {
    network: "../ai-ships/networks/side.cside".to_string(),
    kinds: KINDS.iter().map(ToString::to_string).collect(),
    want: 100,
    tries: 1000,
    threads: std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2).max(1)),
    rounds: 60,
    designs: "../callisto/ship_templates".to_string(),
    out: "pools/even.txt".to_string(),
  };
  let mut given = std::env::args().skip(1);
  while let Some(flag) = given.next() {
    let value = given.next().unwrap_or_else(|| panic!("{flag} needs a value"));
    let number = |v: &str| v.parse().unwrap_or_else(|_| panic!("{flag}: not a number: {v}"));
    match flag.as_str() {
      "--network" => args.network = value,
      "--kinds" => args.kinds = value.split(',').map(ToString::to_string).collect(),
      "--want" => args.want = number(&value) as usize,
      "--tries" => args.tries = number(&value),
      "--threads" => args.threads = number(&value) as usize,
      "--rounds" => args.rounds = number(&value) as u32,
      "--designs" => args.designs = value,
      "--out" => args.out = value,
      _ => panic!("unknown option {flag}"),
    }
  }
  args
}

/// What the workers share: the fights still to try, and the even ones found.
struct Work {
  queue: VecDeque<(Kind, u64)>,
  found: BTreeMap<&'static str, Vec<u64>>,
  tried: BTreeMap<&'static str, u64>,
}

/// Play the fight `kind` draws for `seed` until it is settled.
async fn calibrate(kind: Kind, seed: u64, args: &Args) -> Tally {
  let designs = callisto::ship::get_ship_templates_snapshot();
  let world = generate(kind, seed, &designs);
  let path = std::env::temp_dir().join(format!("calibrate-{}-{}-{seed}.json", std::process::id(), &kind.name()[4..]));
  std::fs::write(&path, world.to_scenario_file_json().expect("a generated fight serializes"))
    .expect("the temporary directory is writable");
  let scenario = path.to_string_lossy().into_owned();
  let name = format!("side~:{}", args.network);
  let commanders =
    |_side: &str, seed: u64| callisto_rl::commander::named(&name, seed).map(|commander| (name.clone(), commander));
  let mut tally = Tally::default();
  let mut game = 0;
  while tally.even().is_none() {
    game += 1;
    let outcome = play(&scenario, &commanders, args.rounds, game, None)
      .await
      .unwrap_or_else(|e| panic!("{}{FIXED_MARK}{seed}: {e}", kind.name()));
    let sides: Vec<&String> = outcome.sides.keys().collect();
    tally.add(
      outcome
        .winner
        .as_ref()
        .and_then(|winner| sides.iter().position(|side| *side == winner)),
    );
  }
  let _ = std::fs::remove_file(&path);
  tally
}

fn main() {
  let args = Arc::new(args());
  let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
  runtime.block_on(async {
    callisto::ship::replace_ship_templates(
      callisto::ship::load_ship_templates_from_dir(&args.designs)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", args.designs)),
    );
  });
  let kinds: Vec<Kind> = args
    .kinds
    .iter()
    .map(|kind| Kind::parse(&format!("gen:{kind}")).unwrap_or_else(|| panic!("no kind of fight called {kind}")))
    .collect();
  // Seeds in turn, the kinds interleaved, so every kind gets going at once.
  let queue = (0..args.tries)
    .flat_map(|seed| kinds.iter().map(move |kind| (*kind, seed)))
    .collect();
  let work = Arc::new(Mutex::new(Work {
    queue,
    found: BTreeMap::new(),
    tried: BTreeMap::new(),
  }));
  println!(
    "calibrating {} with {} on {} threads: {GAMES} games a fight at most",
    args.kinds.join(","),
    args.network,
    args.threads
  );

  let workers: Vec<_> = (0..args.threads)
    .map(|_| {
      let (args, work) = (Arc::clone(&args), Arc::clone(&work));
      std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        loop {
          let next = {
            let mut work = work.lock().unwrap();
            let want = args.want;
            let found = &work.found;
            let open = |kind: &Kind| found.get(kind.name()).map_or(0, Vec::len) < want;
            let at = work.queue.iter().position(|(kind, _)| open(kind));
            at.and_then(|at| work.queue.remove(at))
          };
          let Some((kind, seed)) = next else { break };
          let tally = runtime.block_on(calibrate(kind, seed, &args));
          let mut work = work.lock().unwrap();
          *work.tried.entry(kind.name()).or_default() += 1;
          if tally.even() == Some(true) {
            work.found.entry(kind.name()).or_default().push(seed);
            println!(
              "{}{FIXED_MARK}{seed}: even, {}-{}-{}",
              kind.name(),
              tally.won[0],
              tally.won[1],
              tally.drawn
            );
          }
        }
      })
    })
    .collect();
  for worker in workers {
    worker.join().expect("a calibrating thread panicked");
  }

  let work = work.lock().unwrap();
  let mut lines = vec![format!(
    "# Even generated fights, each played as drawn: found by src/bin/calibrate.rs with {}.",
    args.network
  )];
  for kind in &kinds {
    let mut seeds = work.found.get(kind.name()).cloned().unwrap_or_default();
    seeds.sort_unstable();
    let tried = work.tried.get(kind.name()).copied().unwrap_or(0);
    println!("{:<14} {:>4} even of {tried:>5} tried", kind.name(), seeds.len());
    lines.extend(seeds.into_iter().map(|seed| format!("{}{FIXED_MARK}{seed}", kind.name())));
  }
  if let Some(dir) = std::path::Path::new(&args.out).parent() {
    std::fs::create_dir_all(dir).expect("the pool's directory can be made");
  }
  std::fs::write(&args.out, lines.join("\n") + "\n").unwrap_or_else(|e| panic!("{}: {e}", args.out));
  println!("wrote {}", args.out);
}
