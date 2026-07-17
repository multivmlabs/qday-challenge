# Implementation Plan — Hardware-Weighted Windowed Point-Addition Challenge

> Target spec: `hardware-challenge-description.md` (v1.0, 16 Jul 2026).
> Base code: `ecdsafail-challenge/` (crate `quantum_ecc`).
> Scope: adapt the existing single-track Toffoli×qubits challenge into the
> three-leaderboard, opaque-table, LOOKUP-lease, hardware-weighted challenge.

This plan has two parts:

- **Part A** answers the architecture question: how to structure per-track
  build functions and profile selection.
- **Part B** is the phased implementation plan (files, types, functions,
  acceptance checks) grounded in the current repo.

---

## Part A — Architecture decision

### A.1 Three independent challenges (design decision)

**The three tracks are three independent challenges, not one artifact scored
three ways.** Each challenge has its own build entry, its own frozen artifact,
its own evaluator run, its own single profile, and its own leaderboard. A circuit
built for the neutral-atom challenge is evaluated and scored **only** against the
neutral-atom profile; there is no cross-scoring of one artifact against all three.
A contestant works one challenge at a time.

What is shared is the **infrastructure around the build function**, not the
arithmetic inside it (see A.2). One repo provides one frozen harness — builder
API, opcode set, circuit output format, simulator, table binding + lookup
semantics, correctness/cleanup checks, profiles, scoring, artifact + sample
source — and each of the three challenges instantiates that harness bound to
exactly one profile. Independence is at the challenge / artifact / scoring /
leaderboard level.

The **contents of the build function are the submission** — see the boundary in
A.2. Two things must not be conflated inside a single challenge:

1. **Scoring profile** — this challenge's own frozen weight table `w_h(g)`,
   normalized per-column so CCX = 1 (see Phase 7). The correctness checks,
   simulator, and `Q_peak` logic are the *same harness code* across challenges,
   but each run applies only its own profile.

2. **The submission** (what the build function emits). This is contestant-owned.
   The *optimal* circuit differs per hardware because the weights swing 20–380×
   (verified against spec §8), which is exactly why each challenge takes its own
   submission:

   | Operator | Neutral | Ion | Superconducting |
   |---|---:|---:|---:|
   | `X` | 0.478 | 0.033 | 0.042 |
   | `Z`, `NEG` | 0 | 0 | 0 |
   | `CZ` | **0.026** | 0.267 | 0.068 |
   | `CX` | **0.983** | 0.333 | 0.153 |
   | `CCZ` | **0.043** | 0.933 | 0.915 |
   | `CCX` | 1 | 1 | 1 |
   | `SWAP` | 2.948 | 1.0 | 0.458 |
   | `R` (reset) | **47.8** | 0.333 | 0.424 |
   | `HMR` (measurement) | **382.8** | 3.033 | 1.314 |

   Reading it per column (each normalized to its own `CCX` = 1): on neutral atoms
   the diagonal `CZ`/`CCZ` are ~20–40× cheaper than `CX`/`CCX` and measurement is
   ~380× a Toffoli; on ion and superconducting `CX` is far cheaper than `CCX`
   (0.33 / 0.15) and measurement is cheap (3.0 / 1.3).

   A circuit that is optimal on superconducting (cheap measurement-based
   uncompute, `HMR`=1.31) is catastrophic on neutral atoms (`HMR`=382.8). Since
   the challenges are independent, each takes its own submission, optimized on its
   own.

**Conclusion.** Use a per-challenge submission selected by a `--track` flag. The
flag picks which challenge you build and evaluate end to end; each builds,
evaluates, and scores against **only its own** profile and leaderboard. There is
no shared artifact and no all-profile scoring. The harness around the build
function is shared and frozen; the build function's contents are the submission.

### A.2 The submission / infrastructure boundary

This is the key boundary, and it mirrors the existing ecdsafail split (untrusted
`build_circuit` calls `point_add::build`; trusted `eval_circuit` does everything
else). Nothing about the arithmetic is prescribed by the harness.

```
  ┌──────────────────────────── SUBMISSION (contestant-owned, editable) ┐
  │ the body of build(builder, instance, registers)                     │
  │   • field mul / square / inverse (Kaliski, GCD, …) — their choice   │
  │   • mod add/sub, the point-add schedule — their choice              │
  │   • whether/how to use LOOKUP/UNLOOKUP, view widths — their choice  │
  │   • coherent vs measurement-based uncompute, ancilla budget — theirs│
  │ Harness only checks the RESULT: valid, correct, clean, in-limits.   │
  └──────────────────────────────────────────────────────────────────┬─┘
                      emits op stream (ecdsafail format + LOOKUP/UNLOOKUP)
                                                                       ▼
  ┌──────────────── SHARED / FROZEN INFRASTRUCTURE (identical, all 3) ──┐
  │ builder API (alloc, gates, lookup/unlookup leases, derive_table)    │
  │ opcode set + canonical circuit/artifact format                      │
  │ bit-sliced simulator + lazy table binding + lookup semantics        │
  │ correctness/phase/ancilla categories, structural validation         │
  │ profiles (data) · weighted scoring · Q_peak · sample source · sign  │
  │  ── instantiated per challenge, bound to ONE profile ──             │
  └─────────────────────────────────────────────────────────────────────┘
```

Consequences:

- The harness fixes **one** build signature (a free function `window_point_add::
  build`, A.3) — the signature/types spec §3 defines. (Spec §3 and this plan
  agree: the entry point is a free `build` function, not a trait.) Each challenge
  provides its own `build`; internals are out of scope for the harness.
- **Do not** put arithmetic, a "core library," `CostPolicy`, or rewrite passes
  into the frozen harness. What a contestant writes inside their own hardware
  crate is **entirely their decision** — a universal circuit copied into each
  crate, or three specialized ones. Because the crates are isolated (below), any
  code reused across tracks must be *duplicated* into each crate; live
  cross-crate sharing is not allowed. (The repo's existing rewrite passes —
  `constprop.rs`, `support_rewrites.rs`, `single_ccx_fanout.rs`,
  `mbu_clean_and.rs` — can be copied into a crate that wants them, but none of
  that is harness code.)
- **Per-hardware isolation enforced by the crate graph.** The repo is a Cargo
  **workspace**: a frozen `harness` library crate, plus one binary crate per
  challenge. A track crate depends on `harness` only — never on the other track
  crates — so it literally *cannot name* another track's code (a cross-track
  `use` fails to compile, not just review):

  ```
  Cargo.toml            # [workspace]
  harness/              # lib crate — FROZEN: circuit, builder, sim, table,
                        #   verify, score, profiles, artifact + the eval binary
  neutral_atom/         # bin crate, deps = harness; src/window_point_add/  (editable)
  trapped_ion/          # bin crate, deps = harness; src/window_point_add/  (editable)
  superconducting/      # bin crate, deps = harness; src/window_point_add/  (editable)
  ```

  `cargo build -p trapped_ion` compiles only `harness` + `trapped_ion`; the other
  two crates are not in the dependency graph, so they can't be built, referenced,
  or broken by that build. Each challenge ships its own benchmark manifest whose
  `editablePaths` names **only its own** `window_point_add` folder (replacing
  today's single `editablePaths: ["src/point_add"]`). Build isolation (crate
  graph) + edit isolation (`editablePaths`) together guarantee that targeting one
  hardware cannot change or depend on another's circuit.

### A.3 Entry point per track (no dispatch table, no trait)

Because each track is its own crate, there is **no runtime dispatch over all
three submissions** (that would compile all three and defeat isolation). Each
track crate has a tiny frozen `main` that hands its own `build` to the harness
runner, which owns the fixed register/instance setup (A.5):

```rust
// harness/ (FROZEN, shared)  — the fixed API types + the runner
#[derive(Clone, Copy)]
pub enum Track { NeutralAtom, TrappedIon, Superconducting }
pub type BuildFn = fn(&mut CircuitBuilder, &WindowInstance, &WindowRegisters)
                      -> Result<(), BuildError>;
/// Frozen: allocate+declare public registers, build instance, call `build`,
/// validate, write the track-bound artifact.
pub fn build_circuit(track: Track, build: BuildFn);

// trapped_ion/src/main.rs  (FROZEN 2 lines; the crate's window_point_add/ is editable)
fn main() { harness::build_circuit(harness::Track::TrappedIon,
                                    window_point_add::build); }

// trapped_ion/src/window_point_add/mod.rs  (EDITABLE — the submission)
pub fn build(builder: &mut CircuitBuilder,
             instance: &WindowInstance,
             registers: &WindowRegisters) -> Result<(), BuildError> { /* the circuit */ }
```

The free function matches spec §3's signature/types exactly.

- Build a challenge with `cargo build -p trapped_ion` (or its benchmark
  command). Its `main` freezes **that challenge's** artifact with the track
  written into the metadata + signed record, binding the artifact to one
  challenge.
- `eval` lives in `harness` and takes `--track`: it runs the shared evaluator
  bound to **only** that profile and emits **one** result record. The `--track`
  must match the artifact's declared track (reject otherwise). No all-profile
  scoring mode.
- Keep the existing env-var research knobs (`POINT_ADD_COUNT_ONLY`, reroll
  nonces); the track is fixed by *which crate you build*, so it needs no flag on
  the build side and is inherently reproducible.

### A.4 Output circuit format (keep ecdsafail's, add two ops)

The emitted circuit stays in the **existing ecdsafail op-stream format** — the
line-based text/`.kmx` form (`KIND [q<t>] [q<c1>] [q<c2>] [b<bit>] [r<reg>] [if
b<cond>]`, one op per line) and its matching binary `ops.bin`, with the same
fixed `Op` record (`kind, q_control2, q_control1, q_target, c_target,
c_condition, r_target`). The **only** additions are the two abstract ops:

```text
LOOKUP    r<index_reg> r<out_reg> t<table_id> l<lease_id>   [if b<cond>]
UNLOOKUP  l<lease_id>                                        [if b<cond>]
```

- Add `Lookup`/`Unlookup` to `OperationType`; extend `Op::from_text` to accept a
  second `r<..>` operand and the new `t<..>` (table/view handle) and `l<..>`
  (lease id) tokens. Every other op line is byte-compatible with today's format,
  so existing tooling (`op_window`, `find_dead_ccx`, parsers) keeps working.
- Table/view declarations reuse the existing register/metadata line mechanism
  (like `REGISTER`/`APPEND_TO_REGISTER`), so the file stays one-op-per-line and
  human-diffable. Full detail in Phase 1.

### A.5 Fixed circuit API — only the build body is editable

Same invariant as ecdsafail (contestant edits only what goes *inside* the
circuit), but the fixed API is the new windowed form. Per spec §1 the target is

```text
|j⟩|Q⟩|0^a⟩  ↦  |j⟩|Q + T[j]⟩|0^a⟩
```

with a 16-qubit quantum index `j`, a quantum affine accumulator `Q=(Qx,Qy)`, and
the opaque compile-time table `T` (2^16 points). The **frozen, non-editable API**
is exactly spec §3 — reproduced verbatim in the harness and never in the editable
path:

```rust
pub struct CurveParameters { modulus, order, a, b, generator_x, generator_y: U256 }
pub struct TableSchema     { window_bits, entries, entry_qubits: usize, entry_type: TableEntryType }
pub struct OpaqueTableHandle<T> { /* private id + public schema only */ }
pub struct WindowInstance<'a>  { curve, window_bits, base_table: OpaqueTableHandle<AffinePointEntry>, instance_id: [u8;32] }
pub struct WindowRegisters<'a> {
    index:    &[QubitId], // 16  qubits, input/output
    target_x: &[QubitId], // 256 qubits, input/output
    target_y: &[QubitId], // 256 qubits, input/output
}
// contestant provides this free function (spec §3 signature):
pub fn build(builder: &mut CircuitBuilder, instance: &WindowInstance, registers: &WindowRegisters)
    -> Result<(), BuildError>;
```

What the contestant may change: **only the body of `build`** — the gates,
ancilla allocations, lookups, and uncomputation inside the circuit. What is
frozen and enforced:

- The `build` **signature** (the `harness::BuildFn` type), the four API structs,
  and the `CircuitBuilder`/opcode surface live in the frozen `harness` crate,
  outside every editable path. A track crate can't change them — it only depends
  on `harness`. This is exactly spec §3, which likewise defines the entry point as
  a free `build` function (no trait).
- The harness (not the submission) **allocates and declares the three public
  registers** in the fixed order/width/type (`index` 16, `target_x` 256,
  `target_y` 256, all input/output) and constructs `WindowInstance` with the
  opaque handle, then calls the contestant's `build`. The body receives these; it
  cannot add, drop, reorder, resize, or retype a public register. Ancillas
  (`|0^a⟩`) are the body's own allocations and must return to `|0⟩`.
- The evaluator independently re-validates public register **order, width, and
  type** against the frozen schema and rejects any mismatch (spec §5.1; see
  Phase 8), so a body that emits the wrong public I/O shape is rejected, not
  silently rescored.
- No table seed, point, coordinate, or entry array is ever in the build API
  (spec §3): the body sees only `CurveParameters`, the `TableSchema`, and the
  opaque handle.

Rationale in one line: **three independent challenges, one frozen harness with a
fixed windowed API; the only editable thing is the body of `build` (the circuit
itself), scored per challenge against only its own profile.**

---

## Part B — Phased implementation plan

Work on a new branch `hardware-weighted-v1` off **`upstream/main`** (the
`ecdsafail/ecdsafail-challenge` upstream). This is the clean base — it has the
frozen harness (`circuit`, `sim`, the build/eval bins) and the TrailMix
arithmetic core (`src/point_add/trailmix_ludicrous/`). The windowed
lookup/use/unlookup wrapper is written **fresh** in Phase 10 against the abstract
lookup API (Phase 3), following the access pattern in spec §3.3 — we do **not**
depend on the earlier `windowed-trailmix-reconciliation` prototype. (Note: the
local `main` fork has diverged from `upstream/main`; base off `upstream/main`
explicitly.)

### Current state on `upstream/main` (what exists to build on)

- Crate `quantum_ecc`, two bins: `build_circuit` (untrusted → `ops.bin`),
  `eval_circuit` (trusted → `score.json`). Trust boundary already = process
  boundary (`src/lib.rs`).
- `src/circuit.rs`: `OperationType` enum (18 variants, indices 0–17). **No**
  `LOOKUP`/`UNLOOKUP`. `Op { kind, q_control1, q_control2, q_target, bit }`.
- `src/point_add/mod.rs`: builder `B` (op vector, per-kind counts, peak qubits,
  phase/register tracking), `build()` emits the **old 4-register classical-offset
  ABI** (`target_x`, `target_y`, `offset_x` bits, `offset_y` bits).
- `src/point_add/trailmix_ludicrous/`: the TrailMix arithmetic core (field ops,
  `gcd`, `ec_add`, `square`, `constprop`, …) — present on `upstream/main`.
- `src/sim.rs`: bit-sliced 64-lane simulator with phase-bit tracking, Toffoli
  count, `HMR` RNG, condition-stack (`cond`) support.
- `src/bin/eval_circuit.rs`: 9024 Fiat-Shamir shots (`fiat_shamir_seed(ops)`),
  correctness + phase-garbage + ancilla-garbage checks, score = Toffoli × qubits.

The windowed lookup wrapper is **not** taken from any prior branch — it is built
fresh in Phase 10 from the abstract lookup API and spec §3.3.

### Phase 0 — Scaffolding

- Create branch `hardware-weighted-v1` **off `upstream/main`**. Convert the single
  crate into a Cargo **workspace**: move all frozen code into a `harness/` lib
  crate (which also owns the `eval` binary), and add three binary crates
  `neutral_atom/`, `trapped_ion/`, `superconducting/`, each `deps = harness` with
  a 2-line `main` and an editable `src/window_point_add/`. Root `Cargo.toml` =
  `[workspace]`; keep deps `alloy-primitives`, `ruint`, `sha3`, `zstd` in
  `harness`.
- Add `profiles/` dir and three benchmark manifests, one per track, each with
  `editablePaths` scoped to its own crate's `window_point_add/` folder.
- Put `challenge_version = "1.0"`, curve constants, and `TableSchema`
  (`window_bits=16`, `entries=65536`, `entry_qubits=512`, `entry_type=Affine`) as
  frozen constants in `harness` (spec §2.2, §3).
- **Accept:** `cargo build --workspace` succeeds; `cargo build -p trapped_ion`
  compiles only `harness` + `trapped_ion` (verify the other two crates are absent
  from that build's unit graph); starter `window_point_add::build` stubs compile.

### Phase 1 — Abstract LOOKUP/UNLOOKUP opcodes & lease model

Files: `src/circuit.rs`, new `src/lease.rs`.

- Extend `OperationType` with `Lookup = 18`, `Unlookup = 19`; add names in
  `from_name`/`to_name`. Bump the `[usize; 18]` count arrays to `[usize; 20]`
  everywhere they appear (grep `[usize; 18]`, `[0; 18]` in `point_add/emit.rs`
  and `mod.rs`).
- Keep the **same fixed `Op` record** (one line per op — see A.4), adding the few
  fields the two new ops need so their operands travel inline like every other
  op, not in a side table:
  ```rust
  // added to Op:
  pub r_target2: RegisterId,  // second register (out_reg for LOOKUP)
  pub table: TableId,         // base/derived view handle (NO_TABLE otherwise)
  pub lease: LeaseId,         // lease id (NO_LEASE otherwise)
  ```
  `LOOKUP` uses `r_target`=index_reg, `r_target2`=out_reg, `table`, `lease`;
  `UNLOOKUP` uses `lease` only. All existing ops leave the new fields at their
  `NO_*` sentinels, so their lines are byte-identical to today. Extend
  `Op::from_text`/serialization to parse/emit the `r<..> r<..> t<..> l<..>` tokens
  of A.4 and update `Op::validate` (per-kind field presence/BANNED rules).
- Lease state machine in `src/lease.rs`: `open(lease_id)`, `consume(lease_id)`,
  invariants — one forward creates exactly one live lease; exactly one matching
  unlookup; same table/index/out-reg; no double-consume; none live at end
  (spec §3.2, §5.2).
- **Accept:** unit tests for lease open/consume, double-consume rejection,
  dangling-lease-at-end rejection.

### Phase 2 — Opaque table + derived-view expression language

Files: new `src/table.rs`.

- `OpaqueTableHandle` (private id + public `TableSchema`, no entry accessor),
  `TableEntryType::{Affine, Infinity}`, `AffinePointEntry`.
- `TableExpr` grammar (spec §2.3, §3.1) — **close it fully**, this is the trust
  surface:
  ```rust
  enum TableExpr {
      PointX, PointY,
      FieldAddConst(Box<TableExpr>, U256),
      FieldMulConst(Box<TableExpr>, U256),
      FieldAdd(Box<TableExpr>, Box<TableExpr>),
      FieldMul(Box<TableExpr>, Box<TableExpr>),
      Neg(Box<TableExpr>),
      Tuple(Vec<TableExpr>),
  }
  ```
  Decisions to freeze in the spec file before coding: **exclude field inverse /
  division** (partial at 0 → violates the "non-total expression" rejection of
  §5.1); all arithmetic is implicitly mod `p`; output width = 256 bits per scalar
  field, summed over tuple members; `derive_table` returns a handle carrying the
  computed width. Provide the standard `T_3x = 3·x` example (spec §2.3).
- `DerivedView { base: handle, expr: TableExpr, entry_qubits: usize }`; register
  in the artifact.
- **Accept:** expression evaluator (used only by the trusted side) reproduces
  `3x mod p` on known secp256k1 points; totality checker rejects any inverse.

### Phase 3 — Builder API (windowed registers + lookup leases)

Files (all in the frozen `harness` crate): rename/extend `B` into the spec's
`CircuitBuilder` surface (`harness/src/builder.rs`); `WindowInstance`,
`WindowRegisters`, and the `build_circuit(track, BuildFn)` runner (spec §3, A.3).

- Register layout changes from 4-register classical ABI to:
  `index` (16 qubits), `target_x` (256), `target_y` (256) — all quantum,
  input/output. **The harness runner owns this setup** (per A.3/A.5):
  `harness::build_circuit` allocates and declares the three public registers in
  fixed order/width/type, constructs `WindowInstance` (opaque handle,
  `instance_id`), calls the track crate's `window_point_add::build(builder,
  instance, registers)`, then validates and freezes the artifact. The submission
  body receives the registers and may only allocate its own ancillas — it cannot
  add/drop/reorder/resize/retype a public register. None of this is editable.
- New builder methods (spec §3.1–§3.4):
  ```rust
  fn derive_table(&mut self, base: Handle, expr: TableExpr) -> Result<Handle>;
  fn lookup(&mut self, table: Handle, index: &[QubitId]) -> Result<Lease>;
  fn unlookup(&mut self, lease: Lease) -> Result<()>;
  ```
  `lookup` allocates a clean output register of the view width, records
  `LookupMeta`, opens a lease, and (for accounting) marks `L(s)+=1`. `unlookup`
  consumes the lease and frees the output register (must be zero → else `anc`).
- `Q_peak` accounting (spec §7): index(16) + accumulator(512) + ancillas + live
  lease outputs + packed derived data. Extend the existing `peak_qubits`
  tracker to include live-lease output registers.
- Keep low-level ops (`x/z/cx/cz/ccx/ccz/swap/hmr/r`, `push/pop_condition`,
  `bit_*`) unchanged.
- **Accept:** a hand-written toy builder emits index/x/y registers + one
  lookup/unlookup pair; artifact validates structurally.

### Phase 4 — Lazy hidden-table binding + reference resolver

Files: `src/table_binding.rs`, reuse `src/weierstrass_elliptic_curve.rs`.

- `HashToNonzeroScalar("base-table-entry", S_t, i)` via SHAKE256 → scalar in
  `[1, n)`; `T[0]=O`; `T[i]=[r_{t,i}]G` (spec §4.1). Deterministic per
  `(S_t, i)`, cached.
- Lazy resolver: given the lane's current index value, generate only that row
  (and requested derived views); never materialize the other 65,535 (spec §4.1,
  §6). Cache keyed by `(S_t, i)`.
- **Per-shot input sampling (matches ecdsafail's `[k]G` method).** Randomness
  comes from the shot's domain-separated substream of `sample_seed ‖ H_artifact`
  (§4.4), not the op-stream. The offset is the hidden table entry, so only `j`
  and `Q` are sampled:
  1. read 16 bits → `j ∈ [0, 2^16)`;
  2. read 32 bytes → scalar `k` (256-bit LE); set `Q = [k]G` (reuse
     `curve.mul`; effectively `k mod n`, bias ~2⁻¹²⁸ — negligible, same as
     ecdsafail; do **not** pre-constrain `k`);
  3. reject → redraw `k` if `Q = O` (i.e. `k ≡ 0`);
  4. resolve `P_j = T[j]` (lazy);
  5. reject → redraw `k` (keep `j`, `P_j`) if `j ≠ 0` **and** `Q.x == P_j.x` —
     the single x-equality test is exactly `Q ∈ {P_j, −P_j}`, i.e. spec §2.4's
     `Q≠T[j] ∧ Q≠−T[j]` (`j=0` needs no §2.4 rejection since `P_0=O`).
- Independent expected-output oracle: `(j, Q + P_j)` computed classically (reuse
  `WeierstrassEllipticCurve::add`); `= (j, Q)` when `j=0`.
- **Accept:** for a fixed seed, resolver + oracle agree with a brute-force small
  table; `T[0]=O`; repeated access to an index is consistent; sampled `Q` is
  always finite and, for `j≠0`, never shares an x-coordinate with `P_j`.

### Phase 5 — Bit-sliced evaluator extensions

Files: `harness/src/sim.rs`.

**State model (unchanged substrate).** `Simulator` stays bit-sliced: each qubit
is one `u64` word holding one classical bit per shot, 64 shots/lanes in parallel,
plus a shared per-lane `phase: u64`. In lane `l` the machine is in a definite
computational-basis state; ordinary ops mutate the words under a `cond` lane
mask (`CX`: `qubits[t] ^= cond & qubits[c1]`; `CZ`/`CCZ` flip `phase`). Two
existing helpers gather/scatter a register's integer for one lane —
`get_register(reg, l)` / `set_register(reg, val, l)`. A `LOOKUP` is a
computational-basis permutation `|i⟩|0⟩→|i⟩|T[i]⟩`, so it fits this model as a
**per-lane XOR** — no `2^q` state vector, no QROM gate expansion (spec §6).

**New simulator state:**

```rust
struct LeaseState {
    table_id: TableId,
    index_reg: RegisterId,
    out_reg:   RegisterId,
    index:     [u32; 64],   // per-lane resolved index captured at LOOKUP
    cond:      u64,         // lane mask the LOOKUP executed under
}
// added to Simulator:
leases:          HashMap<u32 /*lease_id*/, LeaseState>,
seed:            [TableSeed; 64],   // one hidden binding per lane (per shot)
resolver:        TableResolver,     // lazy, cache keyed by (seed, table_id, index)
registers:       &[Vec<QubitOrBit>],// from analyze_ops / Circuit.registers
// added to SimStats:
forward_lookups: u64,               // tally for L(s) in the weighted-work formula
```

**`LOOKUP r<index_reg> r<out_reg> t<table_id> l<lease_id>` — for each active lane `l` in `cond`:**

```text
i   = get_register(index_reg, l)              // 16-bit index value in lane l
E   = resolver.resolve(seed[l], table_id, i)  // entry / derived view, lazy + cached
cur = get_register(out_reg, l)
set_register(out_reg, cur XOR E, l)           // |0⟩ → |E⟩ (output was allocated clean)
```

then open the lease (`leases[lease_id] = LeaseState{ …, index[l]=i, cond }`) and
`stats.forward_lookups += executed_shots`. `phase` is untouched (a lookup carries
no diagonal phase). Per-lane bindings: the 64 lanes are 64 independent shots, so
each has its own `seed[l]`; `resolve` generates only the requested
`(seed, table_id, i)` row and caches it (spec §4.1). Using **XOR** (not
assignment) is what makes the inverse trivial.

**`UNLOOKUP l<lease_id>` — for each active lane `l`:**

```text
lease = leases[lease_id]                       // must exist, unconsumed
assert (table_id, index_reg, out_reg, cond) == lease           // else structural reject (§5.2)
assert get_register(index_reg, l) == lease.index[l]            // index restored (§3.2/§4.1)
E   = resolver.resolve(seed[l], table_id, lease.index[l])      // same value as forward
set_register(out_reg, get_register(out_reg,l) XOR E, l)        // |E⟩ → |0⟩
assert get_register(out_reg, l) == 0          // else record `anc` failure (§5.3)
free(out_reg); consume(lease_id)              // UNLOOKUP has zero op cost
```

XOR self-inverse: re-applying `E` zeroes the output. A dirty output (submission
left it ≠ `E`) → nonzero after the XOR → `anc` failure, not a structural reject.
Mismatched handle/index/lanes, missing unlookup, or double-consume → structural
reject.

**Value width.** `get_register` returns `U256`, but a full-point entry is **512
bits** (packed tuples wider), so the lookup path uses a variable-width value
(e.g. `Vec<u64>` limbs / bitvec), not `U256`. `resolve` returns that width from
the view schema.

**Batching.** 64 shots per lane word; `2^20 = 16384 × 64` → full batches, no
partial final batch (spec §4.2). Preserve deterministic parallelism across
batches (each batch's `seed[0..64]` derived from the domain-separated sample
stream). Two new dispatch arms in `apply_iter` implement the blocks above;
every other arm is unchanged.

- **Accept:** lookup/unlookup round-trips a random output to zero on all active
  lanes; a mismatched-index unlookup is rejected; a dirtied output records `anc`;
  a known windowed-add micro-circuit produces `Q+T[j]` on all 64 lanes of a batch.

### Phase 6 — Correctness categories & thresholds

Files: `src/bin/eval_circuit.rs` (major rework), `src/verify.rs` (new).

- Per shot compute three bits (spec §5.3): `cls` (public output wrong: index
  mismatch, coord mismatch, invalid affine encoding), `pha` (nonzero final
  phase), `anc` (nonzero `free_zero`, nonzero lookup output after unlookup, or
  nonzero non-output live qubit). Reuse the existing
  phase-garbage/ancilla-garbage machinery; add `cls` + lease-nonzero checks.
- **`pha` = strict zero (keep ecdsafail's rule).** A shot is `pha` iff its final
  `phase` lane bit is nonzero — i.e. reuse ecdsafail's exact check
  `pha_mask = phase & cond_mask` and count set bits. We deliberately do **not**
  allow a global phase: in the KickMix gate set every phase is ±1, and `NEG` is a
  zero-cost global phase flip, so any circuit that is correct up to a global −1
  can be made exactly zero-phase for free by appending one `NEG`. Strict-zero
  therefore rejects no *useful* circuit, keeps fidelity to the ecdsafail base,
  reuses the existing trusted check, and avoids a global-phase reference anchor.
  (This resolves open-decision #4 and requires aligning spec §2.5/§5.4, which
  currently say a single global phase is allowed.)
- **Define the public output + `cls` precisely (freeze in spec).** The public
  output is the triple `(index, target_x, target_y)` read from the three public
  registers at circuit completion. A shot is `cls` unless **all** hold:
  - **Index preserved:** `index` equals the input `j`, decoded as a 16-bit
    little-endian integer (spec §2.1).
  - **Coordinates canonical:** `target_x` and `target_y` each decode (256-bit
    little-endian, spec §2.1) to an integer in `[0, p)`. A decoded value in
    `[p, 2^256)` is a **non-canonical / invalid affine encoding** and fails `cls`
    on its own.
  - **Correct point:** `(target_x, target_y)` equals the canonical coordinates of
    the expected finite point `Q + T[j]` computed by the reference oracle
    (Phase 4).

  Notes that resolve the earlier open questions:
  - **`O`/`(0,0)` is never a valid output in v1.0.** For every valid input the
    result is finite: `j=0` gives `Q + O = Q` (finite, `Q` unchanged — *not* `O`),
    and for `j≠0` the domain excludes `Q=T[j]` (doubling) and `Q=-T[j]` (sum = `O`)
    (spec §2.4). The all-zero `(0,0)` encoding is reserved for *table entries*
    (`T[0]=O`, spec §2.2) and lookup outputs, **not** the accumulator. If the
    circuit emits `(0,0)` as its output, that is a `cls` failure.
  - **On-curve vs range-only → resolved as range + exact equality.** Because the
    expected output is a single canonical finite point, "equals the expected
    coordinates" already implies on-curve and well-formed; a separate on-curve
    test would be redundant. The evaluator checks canonical range (above) and
    exact equality — nothing more. Affine representation is unique, so there is no
    projective/multiple-encoding ambiguity to admit.
  - `cls` is purely the classical-output check above; phase and cleanup are the
    independent `pha` and `anc` categories (do not fold them in here).
- `N = 2^20`; `F = |cls ∪ pha ∪ anc|`; `p_succ = 1 − F/N`; reject if
  `F/N > θ_err = 0.002` (spec §9). Continue after failures to complete the
  population.
- Inverse + measurement-branch consistency on sampled shots (spec §5.5) — extend
  the existing reverse-replay check to cover `HMR` feed-forward branches.
- **Accept:** synthetic circuits with injected cls/pha/anc faults land in the
  right category; threshold math matches spec (≤2097 failed shots accepted).

### Phase 7 — Hardware profiles + weighted scoring

Files: new `src/profiles.rs`, `src/score.rs`; `profiles/*.json` (3).

- Store **exact rational** weights `w_h(g) = raw(g)/raw(CCX)` (spec §8). Encode
  raw anchors + derivation formulas in each JSON so weights are reproducible;
  ship the decimal table only as a comment. (These were recomputed and verified
  exact — see `hardware-challenge-review.md`.)
- **Weights are normalized per-column (per-profile), independently.** Each
  profile divides by *its own* `raw(CCX)`, so CCX = 1 within every profile and
  every other operator is relative only to that same profile's CCX. There is no
  shared/absolute weight and no cross-profile operator comparison (a neutral-atom
  CCX is never compared to an ion CCX). Enforce this in code: one weight table
  per profile, no global constant reused across profiles; the `2^16` lookup
  charge is expressed in each column's own CCX unit. Consequently `Score_h` is in
  profile-`h` units only and the three leaderboards are never compared numerically
  (spec §9).
- Weighted work per shot (spec §7):
  `W_h(s) = Σ_g n_g(s)·w_h(g) + L(s)·2^16·w_h(CCX)`; `UNLOOKUP` = 0; entry width
  does not affect the surcharge. `w_h(CCX)=1` in all profiles.
- `mean W_h` over 2^20 shots (includes failed shots). `Q_peak` from the frozen
  artifact. `Score_h = Q_peak · mean_W_h / p_succ` — lower better. Each challenge
  computes this against **only its own** profile `h` (the one matching `--track`);
  no other profile is applied (spec §9). Independent recount ignores
  participant-reported counts (spec §5.6).
- **Accept — test against derivable ground truth, not the §10 example.** The
  numbers in the spec's §10 result record are *illustrative*, not an authoritative
  fixture; asserting exact equality to them would be circular (it would enshrine
  any slip in the example). Instead:
  - **Weights vs their own derivation.** In code, recompute every `w_h(g)` from
    the raw anchors + formulas of §8.1/§8.2 as **exact rationals** and assert it
    equals the profile JSON, and that `w_h(CCX) == 1` exactly. This is real ground
    truth (the derivation), independent of any example.
  - **Formula unit tests with trivially-known answers.** Hand-pick tiny inputs
    where the result is obvious: a 1-`CX` circuit ⇒ `W = w_h(CX)`; one forward
    lookup ⇒ `+2^16·w_h(CCX) = 2^16`; `F=0 ⇒ p_succ=1`; `F=N ⇒ p_succ=0`;
    `score = Q_peak·W/p_succ` on chosen `Q_peak`,`W`,`p_succ`.
  - **Dual-implementation cross-check (the real regression).** Compute the score
    two independent ways over the **same operator counts produced by an actual
    run** — the harness `score.rs` and a separate exact-rational recompute — and
    assert they agree (spec §5.6 independent recount). Use rationals internally,
    round only for display, so the check isn't float-flaky.
  - **End-to-end golden from a real tiny circuit.** Build an actual `w=1` (or
    hand-countable) circuit, run the full pipeline, and assert the score equals
    the closed form computed by hand from its counts + `Q_peak`.
  - The §10 example may be kept only as a **non-authoritative self-consistency
    smoke check** (does `Q_peak·W/p_succ` equal its own printed `score`?), never
    as a required output of our code.

### Phase 8 — Canonical artifact, sample-source, signed record

Files: new `src/artifact.rs`; `src/bin/eval_circuit.rs`.

- Canonical artifact bytes: challenge/curve/schema ids, execution stream, public
  register decls, base+derived table schemas & expressions, lease decls, resource
  lifetimes (spec §3.5). `SHA-256` identity digest + `SHAKE256_256` artifact hash.
- `H_artifact = SHAKE256_256(artifact bytes)`; if no replay seed,
  `sample_seed = SHAKE256_256(osrng_256 ‖ H_artifact)` chosen **after** freeze
  (spec §4.4). Domain-separated XOF streams → targeted-case schedule, per-shot
  table seed, `j`, `Q`, measurement outcomes.
- Structural validation gate (spec §5.1) incl. resource limits: 250M ops, 16,384
  live qubits, 2^20 classical bits, condition depth 1,024. Reject malformed
  artifacts, non-total views, bad leases.
- **Enforce the fixed API (A.5):** re-validate the public register declarations
  against the frozen schema — exactly three public registers in order `index`
  (16, qubit, I/O), `target_x` (256, qubit, I/O), `target_y` (256, qubit, I/O) —
  and reject any incorrect order, width, or type, plus any curve/schema/instance
  digest mismatch (spec §5.1). A body that emits the wrong public I/O shape is
  rejected, not rescored.
- Emit the §10 result record JSON; sign over identity digest + artifact hash +
  versions + sample seed.
- **Accept:** replay with a stored `sample_seed` reproduces the score bit-for-bit;
  changing one op changes `H_artifact` and the seed.

### Phase 9 — Official evaluation driver (per-submission pipeline)

Files: the `harness` `eval` binary + an orchestration module. This phase does not
add new algorithms — it **assembles Phases 1–8 into the single authoritative
per-submission run** (context 2 in "What runs when"). It is the structure that
executes whenever a contestant submits, so it must be specified as one cohesive
pipeline rather than left implicit across the component phases.

- **Entry:** `eval --track <t>` consumes the frozen artifact emitted by that
  track's `build_circuit` (the untrusted build stage already ran once and froze
  the artifact; `eval` never imports or runs participant source — trust
  boundary, spec §3.5/§4.4). Reject if `--track` ≠ the artifact's declared track.
- **Ordered pipeline (spec §5 order); a structural failure aborts, a sampled
  failure is counted and execution continues:**
  1. Parse + **structural validation** (§5.1): opcode/operand/lease well-form
     -edness, condition-stack balance, resource limits, the fixed-API public
     register order/width/type (A.5), curve/schema/instance digest, view
     totality. → reject on failure.
  2. **Freeze** artifact bytes; compute identity `SHA-256` and
     `H_artifact = SHAKE256_256` (Phase 8).
  3. **Derive `sample_seed`** from OS randomness ‖ `H_artifact` (or a supplied
     replay seed) — *after* freeze (Phase 8, §4.4).
  4. **Materialize the sample stream:** targeted-case schedule + per-shot
     `(j, Q, table seed, measurement randomness)`; `N = 2^20`, in 64-lane batches
     (`16384 × 64`).
  5. **Execute** each batch on the bit-sliced simulator (Phase 5): bind per-lane
     hidden tables lazily, set inputs (`index=j`, `target=Q`), run the circuit
     incl. `LOOKUP`/`UNLOOKUP`.
  6. **Classify + validate per shot:** `cls`/`pha`/`anc` (Phase 6); lookup-lease
     structural validation (§5.2); tally operator counts + forward lookups by
     **independent recount** (§5.6), ignoring any participant-reported counts.
  7. **Aggregate:** `F = |cls ∪ pha ∪ anc|`, `p_succ = 1 − F/N`; reject if
     `F/N > θ_err`. Complete the whole population regardless of failures.
  8. **Score:** `mean W_h` under **this track's** profile, `Q_peak` from the
     artifact, `Score_h` (Phase 7).
  9. **Emit + sign** the result record (§10, Phase 8).
- **Reject vs fail taxonomy (make explicit):** a *structural* problem (bad
  artifact, broken lease, wrong public shape, over a resource limit, threshold
  exceeded) rejects the whole submission with a reason; a *sampled* problem
  (`cls`/`pha`/`anc` on a shot) is counted toward `F` and does not abort.
- **Operational constraints:** one authoritative run, no separate leaderboard
  audit (§4.2); sandboxed build stage has no network (§4.4); deterministic given
  the seed (enables replay); batch parallelism must preserve deterministic
  results.
- **Accept:** on a minimal valid artifact (and later the Phase 10 reference), a
  full run emits one signed record; a structurally invalid artifact is rejected
  *before* scoring with a clear reason; a population with `F/N > θ_err` is
  rejected; a fixed replay seed reproduces the record bit-for-bit.

### Phase 10 — Reference / starter submissions (participant-editable)

> This phase produces **submissions**, not harness. Everything here lives in a
> track crate's editable `window_point_add/` folder and can be replaced wholesale
> by a contestant. The `harness` crate must not depend on any of it. Ship it as a
> working starting point (and as the baseline for the leaderboards), nothing more.

Files (all editable, one isolated crate per track):
`neutral_atom/src/window_point_add/`, `trapped_ion/src/window_point_add/`,
`superconducting/src/window_point_add/`, each exposing the free function
`window_point_add::build`. Any shared code a contestant wants must be *copied
into* their own crate (or placed in the frozen `harness` by the maintainer) — one
track crate cannot reference another's, since it doesn't depend on it.

- Starting point: the TrailMix arithmetic core is already on the `upstream/main`
  base (`trailmix_ludicrous/`) — reuse it for the field/EC arithmetic. Write the
  windowed wrapper **fresh** (no prior-branch code): wrap each coordinate access
  in `builder.lookup()` / `builder.unlookup()` (Phase 3) following spec §3.3 —
  the three logical lookup sites (`T[j]`, `T_3x[j]`, `T[j]`) and the explicit
  `c=(j≠0)` infinity branch so `j=0` leaves `Q` unchanged. This structure is the
  contestant's to change; ship it only as a correct, readable baseline.
- The three starter submissions may begin **identical** and then diverge as a
  contestant optimizes each against its own weights. Optional guidance for
  whoever does that (from the verified weights — purely advisory, not harness):

  | Signal | Neutral atom | Trapped ion | Superconducting |
  |---|---|---|---|
  | Uncompute style | coherent (avoid `HMR`=382, `R`=48) | MBU affordable (`HMR`=3) | MBU cheap-ish (`HMR`=1.3) |
  | Preferred 2-/3-qubit basis | diagonal `CZ`/`CCZ` (0.026/0.043) | minimize entanglers; `CX` ok (0.33) | minimize `CCX`/`CCZ`; `CX`/`CZ` cheap |
  | `SWAP` policy | avoid (2.95) → relabel | neutral (1.0) | free-ish (0.46) |
  | Lookup fusion width | wider views to cut count if qubit budget allows | balance | balance |

  The repo's existing rewrite passes (`support_rewrites`, `single_ccx_fanout`,
  `mbu_clean_and`, `constprop`) are available to a submission that wants them.
- **Accept:** each starter submission passes correctness at `w=1,2,3` and the
  `w=16` lazy mode under its own `--track`, and produces a valid baseline score
  on its own leaderboard.

### Phase 11 — Local testing modes & baselines

Files: `tests/`, `src/bin/eval_circuit.rs` flags.

- Small-window dev modes `w=1,2,3` exhaustive-index; deterministic seeds;
  multiple local tables; official `w=16` lazy mode (spec §4.3). Each dev run is
  bound to one `--track`, like the official run.
- **Seed the leaderboards with reference circuits (pre-launch calibration).** Run
  two known circuits through each challenge separately (build + evaluate under
  that track) and record their scores as that leaderboard's starting numbers:
  - the **André reference** — the textbook unoptimized 3-lookup windowed design
    (spec §3.3), i.e. the Phase 10 starter submission itself;
  - the **current ECDSA.fail frontier** — that same windowed wrapper with the
    stronger TrailMix arithmetic core dropped in (best-known arithmetic).

  Both must be expressed against the new windowed API (index/target_x/target_y +
  `LOOKUP`/`UNLOOKUP`). This step exists to (1) **seed** each leaderboard so a new
  submission has an anchor to beat and a sense of "good"; (2) **sanity-check the
  whole pipeline** on a real million-op circuit, not just toy tests — a broken
  weight table or `Q_peak` bug shows up as an obviously wrong baseline; (3)
  **confirm the profiles differentiate** — the same circuit should score
  differently across tracks in the direction the weights predict (a
  measurement-heavy circuit far worse on neutral atoms than superconducting); and
  (4) become a **regression anchor** — later harness changes should leave these
  reference scores stable or change them predictably. (Spec §12 open item;
  matches the v0.2 draft's "decisions before launch".)
- **Accept:** CI runs, per track and in a few minutes, the deterministic
  conformance tests (small windows `w=1,2,3`, exhaustive indices, spec §4.3) plus
  a **reduced-N scoring smoke test** — the *same* build→simulate→classify→score
  pipeline as the official run but with far fewer shots (e.g. `N = 2^14 = 16,384`,
  still a whole number of 64-lane batches). Its only job is pipeline health: it
  catches panics, build breakage, and implausible output (NaN/negative/wildly-off
  scores), giving fast developer feedback. It is **not** authoritative and must
  **never** be used to accept or rank a real submission: at `2^14` the
  `p_succ`/threshold statistics are far too noisy to certify anything. Real
  qualification and scoring always use the full `N = 2^20` run (Phase 9 driver /
  Phase 12 sign-off).

### Phase 12 — Verification & sign-off

- Recompute each profile's weight table from its JSON anchors in-code as **exact
  rationals** and assert equality (regression test); the §8 decimals are rounded
  for readability, so compare against the rational `raw(g)/raw(CCX)`, not the
  printed decimal (or compare decimals only within a tolerance).
- Property tests: random artifacts with random valid lookup structures
  round-trip and validate; malformed/lease-broken artifacts reject; a
  track-mismatched artifact/eval pair is rejected.
- Reproducibility test: fixed `sample_seed` → identical result record.
- Use a subagent for an independent review of the trust boundary (no participant
  code path reaches the simulator, table values, or seed before freeze).
- **Accept:** for each of the three challenges, a full `w=16`, `N=2^20` run
  completes within the evaluator's time budget and emits its one signed record.

---

## What runs when — three separate contexts

The phases above *build* the harness. In operation there are three distinct run
contexts; don't conflate them (Phase 12 is the first, not the second):

| Context | Trigger | What runs | Frequency |
|---|---|---|---|
| **1. Harness sign-off / harness CI** (Phase 12) | a change to the frozen `harness` crate, or initial launch | weight-table regression, validator property/fuzz tests, reproducibility, independent trust-boundary review, one full `N=2^20` run on the **reference** circuits | per harness change — **not** per submission |
| **2. Per-submission evaluation** (the official scoring run — the **Phase 9** driver) | a contestant submits to a track | build **only that track's** `window_point_add`, freeze artifact, structural + lookup validation (§5.1/§5.2), full `N=2^20` evaluation under **that track's** profile → `cls`/`pha`/`anc`, threshold, score, signed record (§4.2/§5.3/§10) | once per submission |
| **3. Developer smoke test** (Phase 11 reduced-N) | local dev iteration / author's own quick check | conformance (`w=1,2,3`) + a cheap `N=2^14` score | ad hoc, non-authoritative |

Key distinctions:

- **A submission never triggers context 1.** Submissions can't touch the frozen
  harness (crate isolation, `editablePaths`), so re-running the trust-boundary
  review or weight regression per submission would verify nothing. Those are
  properties of the harness *version*, checked once when the harness changes.
- **Contexts 1 and 2 share the same engine at full scale**, but for different
  purposes: context 1 runs it on the *reference/baseline* circuits to sign off
  the harness; context 2 applies that already-signed harness to each *contestant*
  circuit to produce a leaderboard score.
- **Context 3 is never authoritative** — it exists only for fast feedback and
  must not accept or rank a submission (reduced `N` → noisy `p_succ`).

---

## File-change summary

Workspace root: new `Cargo.toml` (`[workspace]`) replacing the single-crate one.

Frozen `harness/` lib crate (all paths below relative to `harness/src/`, ported
from today's single-crate `src/`):

| Area | New | Modified (ported) |
|---|---|---|
| Opcodes/lease/format | `lease.rs` | `circuit.rs` (Lookup/Unlookup, Op fields, `from_text`) |
| Table/views | `table.rs`, `table_binding.rs` | `weierstrass_elliptic_curve.rs` |
| Builder API + runner | `builder.rs` (extends `B`), `build_circuit(track, BuildFn)` runner | `point_add/*` helpers reused as needed |
| Simulator | — | `sim.rs` |
| Eval/score | `verify.rs`, `profiles.rs`, `score.rs`, `artifact.rs` | `eval` binary (takes `--track`) |
| Profiles (data) | `profiles/{neutral-atom,trapped-ion-qccd,superconducting}-v1.0.json` | `README.md` |
| Benchmark manifests | `benchmark.{neutral-atom,trapped-ion,superconducting}.json` (each `editablePaths` = its crate's folder) | replaces single `benchmark.json` |

Per-track binary crates (each `deps = harness`; only `window_point_add/` is editable):

| Crate | Frozen | Editable |
|---|---|---|
| `neutral_atom/` | `src/main.rs` (2-line call to `harness::build_circuit`) | `src/window_point_add/` |
| `trapped_ion/` | `src/main.rs` | `src/window_point_add/` |
| `superconducting/` | `src/main.rs` | `src/window_point_add/` |

Isolation: each track crate depends only on `harness`, never on a sibling crate,
so cross-track references don't compile; `editablePaths` restricts edits to that
crate's `window_point_add/`.
