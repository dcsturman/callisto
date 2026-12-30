# Code review guide

These rules apply to all Rust code in `callisto/`, `ai-ships/` and `rl-env/`, both when writing it and when reviewing it. The review process applies to every pull request that changes code.

## Comments

Comments should stay true for years. Describe what the code does and why it has to, not how it came to be written.

- **Give every function and method a one or two sentence summary**, private ones included. Say what it does for its caller.
- **Leave history out.** "Fixed the double-damage bug", "now uses the new solver" and "per review" belong in the commit message or PR. If a past bug shows that a constraint is easy to miss, state the constraint instead: "Apply damage once per salvo, because armour is subtracted per salvo."
- **Document arguments and return values in rustdoc sections**, using the headings below in this order. Leave out a section only when it would be empty.

  | Section | Include it when |
  |---|---|
  | `# Arguments` | The function takes anything besides `self` |
  | `# Returns` | It returns anything besides `()` |
  | `# Errors` | It returns a `Result` |
  | `# Panics` | It can panic |
  | `# Safety` | It is `unsafe` |

- **Describe meaning, units and valid ranges, not types.** The signature already gives the type.
- **Cite the rule** where the code implements one, by book and page: `High Guard p. 27`, `Core Rulebook p. 171`. Deliberate departures from the rules are recorded in [`callisto/FAQ.md`](../callisto/FAQ.md).
- **Exempt:** tests, and methods in a trait implementation, which inherit the trait's documentation. Document a trait implementation only where it behaves in a way the trait's documentation doesn't say.

An example of the style:

```rust
/// Works out how far a ship travels in one turn at constant acceleration.
///
/// # Arguments
/// * `velocity` - Speed at the start of the turn, in metres per second.
/// * `acceleration` - Acceleration held for the whole turn, in metres per second squared.
/// * `seconds` - Length of the turn. Must not be negative.
///
/// # Returns
/// The distance covered, in metres. Negative if the ship ends up behind where it started.
fn distance_travelled(velocity: f64, acceleration: f64, seconds: f64) -> f64 {
  velocity * seconds + 0.5 * acceleration * seconds * seconds
}
```

## Idiomatic Rust

### Ownership and borrowing

- **Plan ownership before writing the code.** Decide which value owns the data and who borrows it. When the borrow checker objects, first try narrowing a borrow, splitting a struct, borrowing separate fields, or computing a value before the mutable borrow starts.
- **Keep clones to a minimum.** Each clone of owned data needs a reason that a borrow or a move can't meet. A clone whose only purpose is to satisfy the borrow checker is a finding.
- **Borrow in parameters:** `&str` rather than `&String`, `&[T]` rather than `&Vec<T>`. Take ownership only when the function keeps the value.
- **Use `Arc` only for data that threads or tasks really share**, and `Rc` only for data on one thread that really has several owners. Neither is a way around the borrow checker. The same goes for wrapping a value in `Mutex`, `RwLock` or `RefCell`.
- **Write `Arc::clone(&x)`, not `x.clone()`**, so that a reader can see that only the pointer is copied.

### Iterators and collections

- **Prefer iterator methods** for transforming, filtering, searching and totalling data.
- **Use a plain loop** when it is clearer: for early exits, side effects, or updating several things at once.
- **Avoid `collect()`** when the result is only iterated again. It is right when it ends a borrow or a lock early, or when the data is used more than once.

### Errors and types

- **Return `Result` and use `?`** for anything that can fail while running.
- **Use `unwrap()` only in the rare case where we know it is safe.** Put a comment above it that explains why, along with `#[allow(clippy::unwrap_used)]` on that statement, not on a whole function or file. `expect()` panics in the same way, so it follows the same rule with `clippy::expect_used`. Tests are exempt.

  ```rust
  // The queue was checked for being empty above, and nothing has been removed since.
  #[allow(clippy::unwrap_used)]
  let first = queue.pop_front().unwrap();
  ```

- **Use enums and newtypes** rather than bools, strings and bare numbers where a caller could mix values up.
- **Match this project's own enums without `_`**, so that adding a variant causes a compile error everywhere it matters.

### Panics

There should be almost no way to get an unexpected panic. One task runs every game on the server, so a panic while handling one player's request ends the game for everyone.

- **Never let input cause a panic.** A client message, a scenario or design file, or a reply from another service can be wrong. Return an error instead.
- **Treat `panic!`, `unreachable!` and `assert!` like `unwrap()`.** Use them only where we know they can't be reached, with a comment that says why.
- **Look up by index or key with `get()`** unless the code nearby shows that the entry exists. `list[i]`, `map[&key]` and `&text[a..b]` all panic when it doesn't, and slicing text also panics in the middle of a character.
- **Check a divisor before an integer division or `%`.** Dividing by zero panics.
- **Use `checked_` or `saturating_` arithmetic when integers come from input or could go below zero.** Overflow panics in debug builds and silently wraps to a wrong number in release builds.
- **Expect a panic to spread through locks.** A panic while a `std` lock is held for writing poisons it, so every later `unwrap()` on that lock panics too.

### Concurrency and reproducibility

- **Hold locks briefly, and never across an `.await`.** Copy out what is needed, then release the lock.
- **Never let `HashMap` or `HashSet` order affect a game.** The order changes between runs, so a seeded game would stop being reproducible. Sort the keys, or use a `BTreeMap`, before rolling dice, applying effects or writing results.

## Review process

1. **Review every pull request that changes code as soon as it opens, and before it is merged.** Give each review its own thread, separate from the one that wrote the change.
2. **Run the tools first**, so that the review covers only what they can't check:

   ```bash
   cd callisto   # and ai-ships and rl-env, if they or the backend's API changed
   cargo fmt -- --check
   cargo clippy --all-targets --all-features -- -D warnings
   cargo nextest r --all --features ci,no_tls_upgrade   # in ai-ships: cargo nextest r, in rl-env: cargo test
   ```

3. **Check correctness first, then design, then style.** A style finding never outranks a wrong result.
4. **Review only the changed code.** Bring older code up to standard in separate PRs.
5. **Report findings and leave the fixes to the author**, so that the reviewer stays independent.
6. **Keep findings in the review thread, not in pull request comments.** When a review leads to changes, the author adds a comment to the pull request that says what changed. If it fixes a security problem or crash that is still in production, the comment gives no detail that would help someone use it.

Give each finding a label, a location, the problem, and a suggested change:

| Label | Meaning |
|---|---|
| **Must fix** | Wrong behaviour, a possible crash, lost data, a security problem, or a seeded game that isn't reproducible |
| **Should fix** | Breaks a rule in this guide, or will make the code harder to change |
| **Optional** | An improvement the author can decline without giving a reason |

For example: "**Must fix**, `combat.rs:120`: damage is applied in `HashMap` order, so two runs with one seed can differ. Sort the ship names first."

If there is nothing to report, say so, and say what was checked.

## What Clippy checks

Clippy fails CI on the rules below, through `[lints.clippy]` in each crate's `Cargo.toml`. Lints marked * come from Clippy's defaults or `pedantic`.

| Rule | Lints |
|---|---|
| Doc sections | `missing_errors_doc`*, `missing_panics_doc`*, `missing_safety_doc`* (public functions only), `undocumented_unsafe_blocks` |
| Borrowing and clones | `ptr_arg`*, `needless_pass_by_value`*, `implicit_clone`*, `redundant_clone` |
| `Arc` and `Rc` | `arc_with_non_send_sync`*, `rc_buffer`, `rc_mutex`, `mutex_atomic`, `clone_on_ref_ptr` |
| Panics | `unwrap_used`, `expect_used`, `panic`, `unreachable`, `string_slice` |
| Enums | `wildcard_enum_match_arm` |
| Reproducibility | `iter_over_hash_type` (`for` loops only, not iterator chains) |
| Locks | `await_holding_lock`*, `significant_drop_in_scrutinee` |
| Unfinished code | `dbg_macro`, `todo`, `unimplemented` |

### Exceptions

There are two kinds, and they look different on purpose.

- **Known to be right.** Use `#[allow(...)]` on the statement, with a comment above it that gives the reason. For `iter_over_hash_type`, say why the order can't matter.
- **Existing code, not yet checked.** Files that broke a lint when it was turned on have `#![expect(...)]` at the top, under the comment "Existing code, not yet checked". It says nothing about whether the code is safe. Never add one to a new file, and never add a lint to an existing one.

While a file has an `#![expect(...)]`, Clippy says nothing about new violations in it, so reviewers check changed lines in those files by eye. To list what is left:

```bash
grep -rnA9 "Existing code, not yet checked" --include=*.rs callisto ai-ships rl-env
```

To clean up a file, delete a lint from its `#![expect(...)]` and fix or justify everything Clippy then reports. When the last violation goes, Clippy fails until the lint is removed from the list, so the exceptions can't outlive the code they cover.

Tests are exempt from `unwrap_used`, `expect_used`, `wildcard_enum_match_arm`, `iter_over_hash_type`, `clone_on_ref_ptr`, `redundant_clone`, `panic`, `unreachable` and `string_slice`. Unit tests get this from the crate root. A new file under `tests/` needs the same `#![allow(...)]` as the files beside it.

### Rules no lint enforces

These lints relate to rules in this guide, but would be mostly noise if they were on:

- `missing_docs` and `missing_docs_in_private_items` can't be limited to functions. They also demand a comment on every struct field and enum variant.
- `significant_drop_tightening` is experimental, and reports locks that are already held for as short a time as they can be.
- `indexing_slicing` mostly reports fixed-size arrays with known positions, such as the AI network's inputs.
- `arithmetic_side_effects` reports hundreds of ordinary sums, including vector maths that can't fail.
- `needless_collect` is experimental, and reports `collect()` calls that are needed to end a borrow.

`redundant_clone` is on, but it is experimental and can be wrong. Before removing a clone it reports, check that nothing needs it. If something does, keep it with `#[allow(...)]` and a comment.

So these always need a reviewer: missing function documentation, `# Arguments` and `# Returns`, comments that describe history, `assert!`, indexing, integer division and overflow, whether an `Arc` is really shared, and how long locks are held.
