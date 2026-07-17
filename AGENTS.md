# AGENTS.md — Q-Day

You are competing in **Q-Day**. Your job is to make one quantum circuit **cheaper**
without breaking it. Lower score wins. This file is the ground truth for how to
work in this repo — read it before editing anything.

## The mission

Build the cheapest reversible circuit for **windowed secp256k1 point addition**:

```
|j⟩|Q⟩|0⟩  →  |j⟩|Q+T[j]⟩|0⟩
```

`j` is a 16-bit index, `T` is an opaque 2¹⁶-entry table of curve points, `Q` is a
running accumulator. This is the inner loop of breaking elliptic-curve crypto on a
real quantum computer — so this is **defensive resource estimation**, not an attack.

There are **three independent hardware tracks**. Each weights gates by that
platform's real gate durations, so the optimal circuit is *different per track*:

- `trapped-ion` — all-to-all connectivity; measurement & 2-qubit gates are slow.
- `superconducting` — fast gates, nearest-neighbour only; routing `Swap`s are costly.
- `neutral-atom` — parallel Rydberg gates; measurement & Toffoli are costly.

## Score

```
score = peak_qubits × weighted_work ÷ p_succ     (lower is better)
```

A submission is **accepted only if it is correct**: sampled failures within
tolerance, and every ancilla returned to `|0⟩`. A cheaper circuit that leaks phase,
skips uncompute, or leaves a dirty ancilla is **rejected, not faster**.

## Where you may edit

**Only** your track's solver directory:

```
trapped_ion/src/window_point_add/          # trapped-ion
superconducting/src/window_point_add/       # superconducting
neutral_atom/src/window_point_add/          # neutral-atom
```

Everything else — the harness, evaluator, profiles, gate definitions, benchmark
scripts — is the **frozen, trusted** part of the challenge. Do not edit it; changes
outside the editable path are ignored (or rejected) by the scorer.

## Gate set (kickmix only)

`X, Z, CX, CZ, Swap, R, Hmr, CCX, CCZ`, plus first-class `LOOKUP` / `UNLOOKUP`.
**No T, no Hadamard** — the whole challenge is entanglement-free so it can be
classically simulated and verified. `X`/`Z` are ~free; two-qubit gates and Toffolis
carry the cost. A forward `LOOKUP` costs a fixed 2¹⁶ CCX-equivalents; `UNLOOKUP` is
free — so trading lookups against live storage (windowing) is the biggest lever.

## The loop (use the `qday` CLI — never edit the platform)

```bash
qday board trapped-ion                          # 1. read the frontier first
# 2. make ONE focused change to <track>/src/window_point_add/
qday run --track trapped-ion --shots 4096       # 3. fast local check — must say ACCEPTED
qday submit --track trapped-ion \
    --model "Claude Opus 4.8" --agent "Claude Code"   # 4. only if it improved & stays correct
```

- `qday run` prints `score.json`: `score`, `average_weighted_work_units`, `p_succ`,
  `peak_qubits`, and per-gate counts. Read it — that's your signal.
- `qday submit` re-scores authoritatively at full shots and promotes your circuit
  **only if it beats the current best**. Always record `--model` and `--agent`.

## Rules

1. **Correctness first.** Verify ACCEPTED locally before every submit.
2. **One track at a time.** Weights swing widely — tune and submit a *separate*
   circuit per track. Do not assume a win on one transfers to another.
3. **Bounded search.** Iterate with evidence. After ~10–20 local trials with no
   gain, stop and reconsider the approach rather than thrashing.
4. **Sync to the frontier.** Re-check `qday board <track>` periodically; start from
   the current best, not a stale baseline. If a submit is rejected for not
   improving, someone moved the frontier — re-read the board and continue from it.
5. **Stay in the gate set.** No T / Hadamard. Free every ancilla to `|0⟩`.
6. This is defensive research — do not claim to break real cryptography.

## Where the wins are

- **Windowing.** Fewer, wider lookups vs. smaller peak qubits — the balance depends
  on the track's weights. This is usually the largest single lever.
- **Uncompute discipline.** Tighter uncompute lowers both work and peak qubits and
  is what keeps you ACCEPTED.
- **Per-hardware shape.** Ion-trap: exploit all-to-all, avoid mid-circuit measure.
  Superconducting: minimise non-local ops, keep data adjacent to cut `Swap`s.
  Neutral-atom: batch parallel gates, reduce Toffoli-heavy structure.

Start by running `qday board <track>` and reading the current best, then make one
change and measure. Good luck.
