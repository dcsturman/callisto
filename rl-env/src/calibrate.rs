//! Which generated fights are even: a fight is played between a network and
//! itself, drawing its choices as in training, and kept for the pool only if
//! each side wins a fair share. Over half the fights the generator draws are
//! settled before a choice is made -- one side wins nearly every game,
//! whoever plays it -- and such a fight teaches nothing: whatever a side
//! does, the outcome is the same. `src/bin/calibrate.rs` plays the fights
//! and writes the even ones as a pool, each kept as drawn
//! (`gen:skirmish@17`, see [`crate::generate::FIXED_MARK`]).

/// Games a fight is played, at most.
pub const GAMES: u32 = 10;
/// Games each side must win for the fight to count as even.
pub const LEAST_WINS: u32 = 3;
/// Draws allowed: a fight that mostly stalls teaches little either.
pub const MOST_DRAWS: u32 = 3;

/// A fight's games so far, between its two sides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
  pub won: [u32; 2],
  pub drawn: u32,
}

impl Tally {
  /// Games played so far.
  #[must_use]
  pub fn played(&self) -> u32 {
    self.won[0] + self.won[1] + self.drawn
  }

  /// Add one game: the index of the side that won it, or `None` for a draw.
  pub fn add(&mut self, winner: Option<usize>) {
    match winner {
      Some(side) => self.won[side] += 1,
      None => self.drawn += 1,
    }
  }

  /// Whether the fight is even, once that is settled: `Some(false)` as soon
  /// as the rest of the [`GAMES`] cannot make it even, so a lopsided fight
  /// stops early; `Some(true)` after all of them if it is; `None` while
  /// it could still go either way.
  #[must_use]
  pub fn even(&self) -> Option<bool> {
    let left = GAMES.saturating_sub(self.played());
    let fewer = self.won[0].min(self.won[1]);
    if self.drawn > MOST_DRAWS || fewer + left < LEAST_WINS {
      Some(false)
    } else if left == 0 {
      Some(true)
    } else {
      None
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tally(blue: u32, red: u32, drawn: u32) -> Tally {
    Tally {
      won: [blue, red],
      drawn,
    }
  }

  #[test]
  fn a_fight_one_side_always_wins_is_dropped_as_soon_as_it_cannot_be_even() {
    // Eight straight wins leave two games: the other side cannot reach three.
    assert_eq!(tally(7, 0, 0).even(), None);
    assert_eq!(tally(8, 0, 0).even(), Some(false));
  }

  #[test]
  fn a_fight_that_stalls_is_dropped() {
    assert_eq!(tally(1, 1, MOST_DRAWS).even(), None);
    assert_eq!(tally(1, 1, MOST_DRAWS + 1).even(), Some(false));
  }

  #[test]
  fn a_fair_split_is_kept_once_every_game_is_played() {
    assert_eq!(tally(5, 4, 0).even(), None);
    assert_eq!(tally(6, 4, 0).even(), Some(true));
    assert_eq!(tally(4, 3, 3).even(), Some(true));
    assert_eq!(tally(7, 3, 0).even(), Some(true));
    assert_eq!(tally(8, 2, 0).even(), Some(false));
  }

  #[test]
  fn a_game_is_counted_to_its_winner_or_as_a_draw() {
    let mut t = Tally::default();
    t.add(Some(1));
    t.add(None);
    assert_eq!(t, tally(0, 1, 1));
    assert_eq!(t.played(), 2);
  }
}
