# Hardware-Weighted Windowed Point-Addition Challenge

> Final challenge specification, version 1.0 — 16 July 2026

## 1. Challenge objective

Construct a logical quantum circuit for in-place windowed affine point addition
on `secp256k1`:

$$
|j\rangle|Q\rangle|0^a\rangle
\longmapsto
|j\rangle|Q+T[j]\rangle|0^a\rangle.
$$

The scored circuit has:

- a 16-qubit quantum index $j$;
- a quantum affine accumulator $Q=(Q_x,Q_y)$;
- a logical compile-time table $T$ containing $2^{16}$ elliptic-curve points.

The table is represented inside the submitted circuit by an opaque handle.
Participant build code receives its schema but never its entries. Table entries
can be accessed coherently only through the challenge's first-class `LOOKUP`
operation and must be released through its matching `UNLOOKUP` operation.

The trusted evaluator applies lookup semantics directly without constructing a
gate-level QROM. Each executed forward lookup has the fixed analytical cost

$$
2^{16}=65{,}536
$$

`CCX` equivalents. Its matching unlookup has zero operation cost. The width and
lifetime of the lookup result contribute to peak logical qubits.

Participants may perform any number of lookup/unlookup cycles. They may reduce
lookup count by holding wider table data for longer, or use more lookups to
reduce live quantum storage. Correctness, cleanup, and the final score determine
whether a trade-off is beneficial.

The challenge has three independent leaderboards:

1. neutral atoms;
2. trapped-ion QCCD systems;
3. superconducting qubits.

Every leaderboard uses the same circuit artifact, test population, and
error-adjusted score formula. The leaderboards differ only in their frozen
operator weights. A submission may enter any number of tracks, and participants
may submit different circuits to different tracks.

## 2. Mathematical contract

### 2.1 Curve

The challenge uses the `secp256k1` curve

$$
y^2=x^3+7\pmod p,
$$

with:

```text
p  = FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F
n  = FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
Gx = 79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798
Gy = 483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8
```

Coordinates are canonical integers in $[0,p)$ and are encoded little-endian
within their quantum registers. The index register is also little-endian.

### 2.2 Logical base table

The mandatory base table has the schema:

```text
entry count : 65,536
index width : 16 qubits
entry type  : affine secp256k1 point or infinity
entry width : 512 qubits when loaded
```

The point at infinity is encoded in a loaded base-table entry as the all-zero
coordinate pair. This encoding is unambiguous because $(0,0)$ is not a finite
point on `secp256k1`.

For every concrete table binding:

- $T[0]=\mathcal O$;
- every $T[i]$ for $i>0$ is a finite valid `secp256k1` point;
- the same table binding returns the same point for every repeated access to an
  index.

The complete table need not be materialized. A concrete binding may generate
and cache entries lazily while still defining one deterministic logical table
over all 16-bit indices.

### 2.3 Derived table views

A submission may declare any number of deterministic, per-entry views derived
from the opaque base table. A view may project fields, perform classical field
arithmetic, or pack several derived values into a wider entry. It must be a pure
function of the corresponding base-table entry and public curve constants.

For example, a 256-qubit view used by the standard point-addition construction
is:

$$
T_{3x}[i]=3x(T[i])\pmod p.
$$

Derived views are materialized only by the trusted evaluator. Participant code
declares their symbolic expressions but cannot inspect their concrete values.
Every derived view retains the base table's 65,536-entry cardinality, so a
lookup into any view has the same fixed `CCX` charge. Its entry width affects
only the quantum register returned by the lookup and therefore peak qubits.

### 2.4 Valid input domain

An evaluated input is valid when:

- $Q$ is a finite valid `secp256k1` point;
- $0\le j<2^{16}$;
- $Q\ne T[j]$ and $Q\ne-T[j]$ whenever $j\ne0$.

The evaluator rejects and resamples invalid random inputs. The $j=0$ branch is
in scope and must leave $Q$ unchanged. Point doubling and a finite-point sum at
infinity are outside version 1.0.

### 2.5 Quantum behavior

For every valid basis input and concrete table binding, the target clear-shot
behavior is:

- preserve the index register exactly;
- replace the accumulator by the affine encoding of $Q+T[j]$;
- return every quantum ancilla to $|0\rangle$;
- close every lookup lease through exactly one matching unlookup;
- leave the final phase at zero (no residual phase of any kind);
- produce the required result for every supported measurement branch.

The circuit must leave zero net phase, not merely zero *relative* phase: no
global phase is permitted either. This follows the ECDSA.fail convention. It
costs nothing, because in the accepted (KickMix) gate set every phase is $\pm1$
and `NEG` is a zero-cost global phase flip, so any circuit correct up to a global
$-1$ is made exactly zero-phase by appending one `NEG`. These conditions define
the exact target operation. Official acceptance is based on the sampled
clear-pass rate in Section 9.

## 3. Value-independent circuit API

The participant builds a circuit template from public curve parameters, a
16-bit table schema, and an opaque base-table handle. No table seed, point,
coordinate, or entry array is present in the participant-facing build API.

```rust
pub struct CurveParameters {
    pub modulus: U256,
    pub order: U256,
    pub a: U256,
    pub b: U256,
    pub generator_x: U256,
    pub generator_y: U256,
}

pub struct TableSchema {
    pub window_bits: usize, // 16 in official scoring
    pub entries: usize,     // 65,536 in official scoring
    pub entry_qubits: usize,
    pub entry_type: TableEntryType,
}

pub struct OpaqueTableHandle<T> {
    // Private identifier and public schema only.
    // No method exposes concrete entries.
}

pub struct WindowInstance<'a> {
    pub curve: &'a CurveParameters,
    pub window_bits: usize,
    pub base_table: OpaqueTableHandle<AffinePointEntry>,
    pub instance_id: [u8; 32],
}

pub struct WindowRegisters<'a> {
    pub index: &'a [QubitId],     // 16 qubits; input/output
    pub target_x: &'a [QubitId],  // 256 qubits; input/output
    pub target_y: &'a [QubitId],  // 256 qubits; input/output
}

// The participant provides this free function (one per hardware track). The
// trusted runner allocates and declares the public registers, constructs the
// WindowInstance, calls `build`, then validates and freezes the artifact.
pub fn build(
    builder: &mut CircuitBuilder,
    instance: &WindowInstance,
    registers: &WindowRegisters,
) -> Result<(), BuildError>;
```

The participant entry point is a free function `build` with the signature above,
not a trait implementation. This matches the convention of the ECDSA.fail
challenge (`point_add::build`) and keeps the participant surface minimal: the
build/eval trust split and the fixed function signature carry the contract, so no
trait is required. The trusted harness references this function through a fixed
function-pointer type and enforces the exact signature at compile time.

The selected point is never supplied in classical input registers. The same
frozen circuit artifact is evaluated against every concrete table binding.
`instance_id` binds the challenge version, curve, and public table schema; it
contains no table seed or entry-dependent information.

### 3.1 Symbolic derived views

Derived tables are declared inside the circuit template through a restricted,
trusted expression language:

```rust
let points = instance.base_table;

let x3 = builder.derive_table(
    points,
    TableExpr::field_mul_const(
        TableExpr::point_x(),
        U256::from(3),
    ),
)?;
```

The expression and output schema become part of the canonical artifact. The
trusted evaluator interprets the expression for the selected row of each
concrete table. Participant-defined callbacks are not given concrete entry
values.

A participant may create a wider view containing several values:

```rust
let point_advice = builder.derive_table(
    points,
    TableExpr::tuple([
        TableExpr::point_x(),
        TableExpr::point_y(),
        TableExpr::field_mul_const(TableExpr::point_x(), U256::from(3)),
    ]),
)?;
```

This may reduce lookup count, but all loaded tuple fields remain live quantum
data and contribute to peak qubits.

### 3.2 Lookup leases

`LOOKUP` and `UNLOOKUP` are first-class circuit operations:

```rust
let lease = builder.lookup(table_handle, registers.index)?;
let selected = lease.output();

// Use selected without consuming the lease.

builder.unlookup(lease)?;
```

`LOOKUP(table, index)`:

1. requires a valid opaque base or derived table handle;
2. allocates a clean output register of the table view's entry width;
3. applies $|i\rangle|0\rangle\mapsto|i\rangle|T[i]\rangle$;
4. creates a unique, live lookup lease;
5. charges $2^{16}$ `CCX` equivalents when executed.

`UNLOOKUP(lease)`:

1. consumes that exact lease once;
2. requires the same table handle, index register, output register, and index
   value used by the forward lookup;
3. applies the inverse lookup and requires the output register to return to
   zero;
4. releases the output register;
5. has zero operation cost.

Matching total lookup and unlookup counts is insufficient. Every forward lookup
must have one specific matching unlookup, and no unlookup may consume a lease
twice. If a lookup is classically conditioned, its unlookup must execute on the
same shot lanes under a matching condition.

Participants may copy or use selected data between the pair and may keep a
lease live for any duration. They remain responsible for restoring the lookup
output to the value required by the inverse operation.

### 3.3 Standard access pattern

The supplied baseline construction uses three lookup/unlookup cycles:

1. lookup the full point $T[j]$ for the initial coordinate subtraction;
2. lookup $T_{3x}[j]$ for the intermediate coordinate update;
3. lookup the full point $T[j]$ for the final coordinate update.

Its fixed lookup charge is therefore:

$$
3\cdot2^{16}=196{,}608
$$

`CCX` equivalents. This access count is not mandatory. A valid participant
circuit may use fewer or more forward lookups.

### 3.4 Resource management and low-level operations

The builder also exposes:

```rust
alloc_qubit() -> QubitId
alloc_qubits(n: usize) -> Vec<QubitId>
free_zero(q: QubitId)
alloc_bit() -> BitId

neg()
x(q)
z(q)
cx(control, target)
cz(a, b)
swap(a, b)
ccx(control_a, control_b, target)
ccz(a, b, c)
r(q)
hmr(q, result_bit)

bit_store0(bit)
bit_store1(bit)
bit_invert(bit)
push_condition(bit)
pop_condition()
```

New qubits and classical bits start at zero. `free_zero` records a runtime
cleanup obligation and ends a qubit's lifetime. Public input/output registers
remain live for the entire circuit.

The accepted execution opcodes are:

| Category | Operators |
|---|---|
| Abstract table access | `LOOKUP`, `UNLOOKUP` |
| Three-qubit quantum | `CCX`, `CCZ` |
| Two-qubit quantum | `CX`, `CZ`, `SWAP` |
| One-qubit and phase | `X`, `Z`, `NEG` |
| Measurement and reset | `HMR`, `R` |
| Classical | `BIT_INVERT`, `BIT_STORE0`, `BIT_STORE1` |
| Classical control | `PUSH_CONDITION`, `POP_CONDITION` |
| Metadata | resource, register, table-view, and lease declarations |

`HMR` is an X-basis measurement followed by demolition of the measured qubit to
$|0\rangle$; it stores the result in a classical bit. `R` performs the same
demolition/reset and discards the result. Measurement randomness is sampled
independently for every shot.

Higher-level arithmetic helpers must expand into these accepted operations.
There is no gate-level participant-defined lookup implementation in version
1.0 and no unrestricted Hadamard instruction.

### 3.5 Canonical artifact and trust boundary

Participant source runs once in a sandboxed build stage before any concrete
table is bound. The stage records:

- challenge, curve, and schema identifiers;
- the canonical execution stream;
- public register declarations;
- base and derived table schemas and expressions;
- lookup lease declarations;
- quantum and classical resource lifetimes;
- a SHA-256 identity digest of the complete artifact;
- a 256-bit `SHAKE256` artifact hash used by the sample-source derivation.

The trusted evaluator parses the artifact and never imports or executes
participant source. It binds concrete tables only after the artifact is frozen.
Malformed artifacts, non-canonical encodings, invalid view expressions,
undeclared resources, and invalid lease use are rejected.

## 4. Lazy table evaluation

### 4.1 Concrete table bindings

A concrete hidden table is identified by a random seed $S_t$. It defines:

$$
T_{S_t}[0]=\mathcal O,
$$

and, for $i>0$,

$$
r_{t,i}=\operatorname{HashToNonzeroScalar}
(\texttt{"base-table-entry"},S_t,i),
$$

$$
T_{S_t}[i]=[r_{t,i}]G.
$$

The mapping is deterministic for a fixed table seed and index. The evaluator
caches generated entries, so repeated lookups of the same index under the same
binding always return the same point. Separate table seeds define independent
logical tables.

The evaluator generates only rows actually requested by `LOOKUP` operations.
For a normal shot whose lookups all use the unchanged input index $i$, it needs
only $T[i]$ and the requested derived views of that row. It never preprocesses
the other 65,535 entries.

If a circuit changes the index before a lookup, the evaluator lazily resolves
the row at the current index. A matching unlookup requires the index to be
restored to the value captured by its lease.

### 4.2 Official evaluation

The official evaluation is the single authoritative qualification and scoring
run. There is no separate leaderboard audit.

The official population contains both mandatory targeted $w=16$ cases and
random cases. The targeted cases include multiple $j=0$ identity cases and
repeated-access table-consistency checks. They are not a separate all-or-nothing
condition: their outcomes are classified with the same `cls`, `pha`, and `anc`
categories as every other shot and count toward the empirical success
probability and average-cost calculation.

The platform:

1. builds and freezes one value-independent circuit artifact with $w=16$;
2. creates one independent hidden lazy-table binding for each test shot;
3. runs 1,048,576 valid shots drawn from the artifact-bound sample stream;
4. evaluates all ordinary gates and abstract table operations;
5. computes correctness, resource counts, and all three hardware scores from
   that single population.

The official shot count is $2^{20}=1{,}048{,}576$, which is
$16{,}384\cdot64$. This keeps the bit-sliced evaluator's 64-lane batches full
with no partial final batch.

For each shot:

1. sample $j$ uniformly from $\{0,\ldots,2^{16}-1\}$;
2. sample a random finite point $Q=[k]G$, where $k$ is a 256-bit scalar drawn
   from the shot's sample stream; redraw $k$ if $Q=\mathcal O$ (i.e. $k\equiv0$);
3. lazily resolve $P_j=T[j]$ inside the trusted evaluator;
4. resample $Q$ if $j\ne0$ and $Q\in\{P_j,-P_j\}$ (equivalently, if the affine
   $x$-coordinates satisfy $Q_x=P_{j,x}$);
5. compute the expected output $(j,Q+P_j)$ independently;
6. simulate the frozen circuit with that shot's table binding as its lookup
   resolver;
7. compare the output, validate lookup-lease structure, and record `cls`,
   `pha`, and `anc` outcomes.

The participant circuit receives only $(j,Q)$. The selected point $P_j$ remains
inside the trusted lookup evaluator and is never exposed as a classical circuit
input. All lookup and unlookup operations executed during one shot use the same
table binding, so repeated access to an index is consistent. A later shot uses
an independently generated table binding.

### 4.3 Local testing

The local evaluator uses the same separation between circuit construction and
table binding. Participants first build an artifact, then ask the evaluator to
test it using:

- explicit tables supplied to the local evaluator;
- deterministic random-table seeds;
- multiple independently generated local tables;
- small $w=1,2,3$ schemas for fast exhaustive-index development tests;
- the official $w=16$ lazy-table mode.

Explicit table files and seeds are owned by the evaluator process and are not
arguments to participant `build` code. Small-window builds are development
tools only. Official qualification and scoring always rebuild and evaluate the
submission with the fixed 16-bit schema.

### 4.4 Sample source and reproducibility

After the untrusted build stage emits the canonical artifact, the trusted
evaluator freezes the artifact bytes and computes:

$$
H_{\mathrm{artifact}}=
\operatorname{SHAKE256}_{256}(\texttt{artifact bytes}).
$$

If no replay seed is supplied, the evaluator then chooses 256 bits from the OS
CSPRNG and derives the printed sample seed as:

$$
\texttt{sample\_seed}=
\operatorname{SHAKE256}_{256}
(\texttt{osrng\_256\_bits}\,\|\,H_{\mathrm{artifact}}).
$$

Domain-separated XOF streams derived from `sample_seed` and
$H_{\mathrm{artifact}}$ generate the targeted-case schedule, one table seed per
shot, random indices, accumulator points, and measurement outcomes. The OS
randomness is chosen only after the artifact exists, so participant build code
cannot know the official sample stream while generating the artifact.

The evaluator prints and stores `sample_seed` in the signed result record. A
trusted replay run may pass that printed seed directly to the evaluator, but
only after the artifact has already been frozen. An official or replay seed must
not be passed through the full benchmark wrapper, environment, command line, or
other metadata visible to untrusted build code before artifact generation.

During official evaluation, sandboxed builds have no network access. Hidden
table values, failing inputs, and per-case diagnostics are not returned.

## 5. Validation

The trusted evaluator performs the following stages in order.

### 5.1 Structural validation

An artifact is rejected for:

- an unknown or malformed opcode;
- an out-of-range qubit, bit, register, table, view, or lease identifier;
- invalid operand aliasing;
- an unbalanced condition stack;
- use-before-allocation, use-after-free, or double-free;
- an incorrect public register order, width, or type;
- a curve, schema, or instance digest mismatch;
- an invalid or non-total derived-view expression;
- violation of a published resource limit.

Version 1.0 limits the artifact to 250,000,000 execution operations, 16,384
simultaneously live logical qubits, 1,048,576 classical bits, and a maximum
condition-stack depth of 1,024.

### 5.2 Lookup validation

For every artifact and executed shot:

- every `LOOKUP` creates one fresh lease;
- every lease is consumed by exactly one `UNLOOKUP`;
- lookup and unlookup use the same table handle, index register, resolved index
  value, output register, and execution lanes;
- the lookup output has the declared view width and type;
- no lease remains live at circuit completion.

A mismatched, missing, repeated, or branch-inconsistent unlookup rejects the
submission. It cannot be offset by an unrelated unlookup elsewhere in the
circuit. If a structurally valid unlookup leaves table-derived workspace
nonzero, the shot records an `anc` failure rather than a structural rejection.

### 5.3 Sampled correctness categories

The evaluator runs all 1,048,576 official shots. Each shot is classified with
three category bits:

- `cls`: the final public output is classically wrong. This includes an index
  register mismatch, an accumulator-coordinate mismatch, or an invalid affine
  output encoding.
- `pha`: the final phase is nonzero. No phase is permitted, global or relative
  (see Section 2.5); any global $\pm1$ is removable at zero cost with `NEG`.
- `anc`: cleanup is wrong. This includes a nonzero `free_zero` release, a
  nonzero lookup output after `UNLOOKUP`, or any non-output live qubit that is
  nonzero at completion.

A shot is a clear pass only when all three category bits are zero. Category
counts may overlap; a shot with multiple category failures is counted once in
the failed-shot total.

Evaluation continues after sampled failures so the empirical success
probability and average executed cost use the complete fixed population.

### 5.4 Ancilla and phase cleanliness

For every sampled execution:

- a qubit must be zero when `free_zero` releases it;
- every non-output live qubit must be zero at completion;
- the index register must equal its input;
- the final phase must be zero on every valid shot (no residual phase, global or
  relative);
- measurement scratch may remain only in declared classical bits.

Violations are recorded as `cls`, `pha`, or `anc` sampled failures as defined in
Section 5.3. None of the three category counts is required to be zero by itself.
Only the total failed-shot rate is thresholded.

### 5.5 Inverse and measurement-branch consistency

The evaluator applies the ordinary unitary portion followed by its gate-reversed
inverse on sampled executions and records any observed `cls`, `pha`, or `anc`
failure. Abstract lookup inverses are structurally validated through their
leases. `HMR`, `R`, and their classical feed-forward are validated under the
measurement branches reached by the tests.

Measurement-based uncomputation must produce the required output and cleanup on
sampled branches. Branch failures count through the same sampled categories and
are not averaged inside a shot.

### 5.6 Independent recount

All resource metrics, executed ordinary operators, forward lookups, and lookup
`CCX` equivalents are computed from the validated artifact and official
execution traces. Participant-reported counts are ignored.

## 6. Bit-sliced evaluator

The ordinary circuit language consists of computational-basis permutations,
diagonal phases, standardized X-basis measurement/reset, and classical
feed-forward. The evaluator represents each qubit, classical bit, and phase as
a machine-word bit vector and evaluates at least 64 shots per lane batch. It
does not allocate a $2^q$ state vector.

`LOOKUP` is applied directly per active lane by resolving the lane's current
index through its table binding and XORing the selected view entry into the
lease output. `UNLOOKUP` applies the inverse value from the matching lease. No
QROM gate expansion is constructed or simulated.

For $N$ shots and $N_{\mathrm{ops}}$ ordinary and abstract operations, the core
work is approximately

$$
O\!\left(N_{\mathrm{ops}}\frac{N}{64}\right)
$$

machine-word operations, plus lazy generation of the distinct table rows
actually requested. Shot batches may run in parallel while preserving
deterministic results.

## 7. Hardware-weighted work

For hardware profile $h$ and shot $s$, let:

- $n_g(s)$ be the number of executed ordinary operators of type $g$;
- $L(s)$ be the number of executed forward `LOOKUP` operations;
- $w_h(g)$ be the dimensionless profile weight of ordinary operator $g$;
- $w_h(\mathrm{CCX})$ be the profile's `CCX` weight.

The shot's hardware-weighted work is:

$$
W_h(s)=
\sum_g n_g(s)w_h(g)
+L(s)\,2^{16}\,w_h(\mathrm{CCX}).
$$

`UNLOOKUP` contributes zero weighted operations. Entry width does not affect the
lookup surcharge.

The official mean spans all 1,048,576 shots and their independent table
bindings:

$$
\overline W_h=
\frac{1}{1{,}048{,}576}
\sum_{s=1}^{1{,}048{,}576}W_h(s).
$$

The mean includes successful and unsuccessful shots. It is serial
hardware-weighted logical work in relative units, not elapsed runtime; the model
has no scheduler and gives no credit for parallel gates.

`Q_peak` is obtained from the frozen $w=16$ artifact. It includes:

- the 16 index qubits;
- the 512 accumulator qubits;
- ordinary quantum ancillas;
- the output register of every simultaneously live lookup lease;
- copied or packed table-derived data retained by the participant.

Classical bits, table definitions, table values, and internal QROM workspaces
that are not instantiated by the abstract operation do not count as qubits.

## 8. Hardware profiles

All weights are dimensionless relative operation costs. Each hardware profile is
normalized so that `CCX` has weight 1. The evaluator stores exact rational
weights as:

$$
w_h(g)=\frac{\text{raw\_duration}_h(g)}
{\text{raw\_duration}_h(\mathrm{CCX})}.
$$

The decimal values below are rounded for readability. Classical operations,
conditions, resource events, table-view declarations, leases, and `UNLOOKUP`
have zero weight.

| Operator | Neutral atoms | Trapped-ion QCCD | Superconducting |
|---|---:|---:|---:|
| `X` | 0.478469 | 0.033333 | 0.042373 |
| `Z`, `NEG` | 0 | 0 | 0 |
| `CZ` | 0.025837 | 0.266667 | 0.067797 |
| `CX` | 0.982775 | 0.333333 | 0.152542 |
| `CCZ` | 0.043062 | 0.933333 | 0.915254 |
| `CCX` | 1 | 1 | 1 |
| `SWAP` | 2.948325 | 1 | 0.457627 |
| `HMR` | 382.775120 | 3.033333 | 1.313559 |
| `R` | 47.846890 | 0.333333 | 0.423729 |

`LOOKUP` is charged through the formula in Section 7 rather than as a separate
profile row. Because every profile has $w_h(\mathrm{CCX})=1$, one forward
lookup contributes exactly $2^{16}$ relative `CCX` units. `NEG` is a global
phase and has zero physical cost. `Z` has zero cost under the profiles'
virtual-frame contract. `X` is a physical rotation and is charged. `SWAP` is
priced as three `CX` operations.

The profiles exclude scheduling, routing, transport, idle time, control-stack
latency, physical noise, and error correction. Each profile is frozen for a
leaderboard season. A calibration change creates a new profile identifier and
does not alter historical scores.

### 8.1 Profile derivation

| Profile | Primitive calibration | Derived costs |
|---|---|---|
| Neutral atoms | $t_1=5{,}000$ ns, $t_{CZ}=270$ ns, native $t_{CCZ}=450$ ns, $t_R=500{,}000$ ns, direct $t_{HMR}=4{,}000{,}000$ ns | $CX=2t_1+t_{CZ}$; $CCX=2t_1+t_{CCZ}$; $SWAP=3CX$ |
| Trapped-ion QCCD | $t_1=5{,}000$ ns, $t_{MS}=40{,}000$ ns, $t_M=400{,}000$ ns, $t_R=50{,}000$ ns | $CZ=t_{MS}$; $CX=t_{MS}+2t_1$; $CCZ=3t_{MS}+4t_1$; $CCX=CCZ+2t_1$; $SWAP=3CX$; $HMR=t_1+t_M+t_R$ |
| Superconducting | $t_1=25$ ns, $t_{CZ}=40$ ns, $t_M=500$ ns, $t_R=250$ ns | $CX=t_{CZ}+2t_1$; $CCZ=6CX$; $CCX=CCZ+2t_1$; $SWAP=3CX$; $HMR=t_1+t_M+t_R$ |

The trapped-ion profile permits the collective entangling operations used by
its three-entangler `CCZ` construction. The superconducting profile uses an
exact six-`CX` `CCZ` construction. The neutral-atom profile assigns a native
three-qubit diagonal-gate duration.

### 8.2 Calibration rationale and source mapping

The raw durations below are provenance anchors for computing relative weights.
They are not leaderboard units. The challenge fixes these anchors for version
1.0 so that submitted circuits are compared by operator proportions, not by
claims about absolute wall-clock runtime.

| Profile | Raw primitive anchors | Derived raw durations | Rationale and sources |
|---|---|---|---|
| Neutral atoms | $t_1=5{,}000$ ns, $t_{CZ}=270$ ns, $t_{CCZ}=450$ ns, $t_R=500{,}000$ ns, $t_{HMR}=4{,}000{,}000$ ns | $CX=2t_1+t_{CZ}=10{,}270$ ns; $CCX=2t_1+t_{CCZ}=10{,}450$ ns; $SWAP=3CX=30{,}810$ ns | The 270-ns `CZ` anchor follows the neutral-atom logical-processor report of 270-ns entangling gates. The native three-qubit diagonal gate anchor is based on time-optimal Rydberg two- and three-qubit gate constructions. The 500-us readout/reset anchor follows reported 500-us local imaging, while the 4-ms `HMR` anchor follows the optimized repeated-cycle timing reported for fast neutral-atom reuse. The 5-us single-qubit anchor is a frozen representative local-control cost for individually addressed Raman rotations in this profile. |
| Trapped-ion QCCD | $t_1=5{,}000$ ns, $t_{MS}=40{,}000$ ns, $t_M=400{,}000$ ns, $t_R=50{,}000$ ns | $CZ=t_{MS}=40{,}000$ ns; $CX=t_{MS}+2t_1=50{,}000$ ns; $CCZ=3t_{MS}+4t_1=140{,}000$ ns; $CCX=CCZ+2t_1=150{,}000$ ns; $SWAP=3CX=150{,}000$ ns; $HMR=t_1+t_M+t_R=455{,}000$ ns | The QCCD profile uses a representative trapped-ion QEC toolbox timing model and Quantinuum-style QCCD/native-gate semantics. Quantinuum's H2 documentation confirms QCCD operation, native entangling gates, and that mid-circuit measurement should be followed by initialization before reuse. The three-entangler `CCZ` formula follows the global-entangling-gate construction of Ivanov, Ivanov, and Vitanov. |
| Superconducting | $t_1=25$ ns, $t_{CZ}=40$ ns, $t_M=500$ ns, $t_R=250$ ns | $CX=t_{CZ}+2t_1=90$ ns; $CCZ=6CX=540$ ns; $CCX=CCZ+2t_1=590$ ns; $SWAP=3CX=270$ ns; $HMR=t_1+t_M+t_R=775$ ns | The 25-ns one-qubit and zero-cost virtual-`Z` anchors follow Google's Sycamore/Weber datasheet. The 40-ns `CZ` anchor follows Rol et al. The 500-ns mid-circuit measurement anchor follows Bengtsson et al. The 250-ns reset anchor follows Zhou et al.'s photon-depletion wait. The six-`CX` `CCZ`/Toffoli accounting follows the optimal CNOT-cost result of Shende and Markov. |

The basis-change formulas are intentionally simple and deterministic: `CX` is a
native `CZ` or Mølmer-Sørensen entangler plus two one-qubit basis changes;
`CCX` is a `CCZ` plus two one-qubit basis changes on the target; and `SWAP` is
three `CX` operations. These formulas are profile definitions, not compiler
claims.

## 9. Success probability and leaderboard score

Let:

- $N=1{,}048{,}576$ be the official shot count;
- $F_{\mathrm{cls}}$, $F_{\mathrm{pha}}$, and $F_{\mathrm{anc}}$ be the sampled
  category counts;
- $F$ be the number of shots with at least one of `cls`, `pha`, or `anc` set;
- $\theta_{\mathrm{err}}$ be the trusted evaluator parameter
  `max_sampled_error_rate`.

Version 1.0 sets:

$$
\theta_{\mathrm{err}}=0.002.
$$

The empirical success probability is:

$$
p_{\mathrm{succ}}=1-\frac{F}{N}.
$$

A submission is rejected when:

$$
\frac{F}{N}>\theta_{\mathrm{err}}.
$$

For the version 1.0 default, this accepts at most 2,097 failed shots out of
1,048,576, or at least 99.80001% clear passes. No individual category must be
zero.

For hardware profile $h$, the leaderboard score is:

$$
\boxed{
\operatorname{Score}_h=
\frac{Q_{\mathrm{peak}}\,T_h}
{p_{\mathrm{succ}}}
}
$$

where $T_h=\overline W_h$ is the mean hardware-weighted logical work from
Section 7. This is the error-adjusted $Q\times T/p_{\mathrm{succ}}$ metric.
Lower is better within a profile. Because each profile is separately
normalized, numerical scores are not compared across profiles.

## 10. Result record

Every accepted result contains the evidence needed to reproduce its score:

```json
{
  "challenge": "secp256k1-windowed-point-addition",
  "challenge_version": "1.0",
  "profile": "neutral-atom-relative-v1.0",
  "window_bits": 16,
  "logical_table_entries": 65536,
  "table_bindings": 1048576,
  "shots": 1048576,
  "max_sampled_error_rate": 0.002,
  "max_failed_shots": 2097,
  "peak_qubits": 1172,
  "successful_shots": 1048064,
  "failed_shots": 512,
  "classical_failure_shots": 300,
  "phase_failure_shots": 160,
  "ancilla_failure_shots": 100,
  "p_succ": 0.99951171875,
  "average_forward_lookups": 3.0,
  "average_lookup_ccx_equivalents": 196608.0,
  "average_weighted_work_units": 6684694.1244,
  "score": 7838288803.3,
  "average_executed_ordinary_operator_counts": {
    "NEG": 0.0,
    "X": 250000.0,
    "Z": 0.0,
    "CX": 5000000.0,
    "CZ": 2000000.0,
    "SWAP": 0.0,
    "CCX": 1000000.0,
    "CCZ": 250000.0,
    "HMR": 1024.5,
    "R": 0.0
  },
  "artifact_identity_sha256": "...",
  "artifact_sample_shake256_256": "...",
  "sample_seed": "...",
  "sample_seed_source": "trusted-os-random-plus-artifact-hash",
  "weights_version": "neutral-atom-relative-v1.0"
}
```

Average counts may be fractional because conditioned operations can execute on
only part of the shot population. Category counts may overlap, while
`failed_shots` counts the union of `cls`, `pha`, and `anc` failures. The
canonical artifact contains an integer number of instructions and lookup
leases.

The platform signs the result record and binds the signature to the artifact
identity digest, sample-source artifact hash, challenge version, profile
version, evaluator parameters, and sample seed.

## 11. Non-goals for version 1.0

The following are outside the challenge:

- gate-level QROM construction, decomposition, or simulation;
- T gates, magic-state factories, and Clifford+T decomposition;
- circuit scheduling, depth, parallelism, and feed-forward latency;
- device topology, routing, atom movement, ion shuttling, and communication;
- physical gate noise and quantum error correction;
- unrestricted internal Hadamard gates;
- complete addition covering doubling and infinity outputs;
- formal proof of correctness for every possible 256-bit input;
- full scalar multiplication or end-to-end discrete-logarithm resource counts.

## 12. Calibration sources

The version 1.0 profiles use the following source set for the provenance
mapping in Section 8.2:

- Bluvstein et al., [logical quantum processor based on reconfigurable atom
  arrays](https://www.nature.com/articles/s41586-023-06927-3), for
  neutral-atom local imaging and 270-ns entangling-gate timing.
- Bluvstein et al., [fault-tolerant neutral-atom architecture for universal
  quantum computation](https://www.nature.com/articles/s41586-025-09848-5),
  for optimized 4-ms neutral-atom repeated-cycle timing.
- Jandura and Pupillo, [time-optimal two- and three-qubit gates for Rydberg
  atoms](https://quantum-journal.org/papers/q-2022-05-13-712/), for native
  neutral-atom two- and three-qubit diagonal-gate assumptions.
- Bermudez et al., [trapped-ion QEC toolbox and fault-tolerance
  assessment](https://arxiv.org/abs/1705.02771), for the representative QCCD
  timing model.
- Quantinuum, [H2 operation and native-gate
  documentation](https://docs.quantinuum.com/systems/user_guide/hardware_user_guide/h2.html),
  for QCCD operation, native entangling-gate semantics, and mid-circuit
  measurement/reset behavior.
- Ivanov, Ivanov, and Vitanov, [three- and four-qubit gates by global
  entangling gates](https://arxiv.org/abs/1503.02514), for the trapped-ion
  three-entangler `CCZ` construction.
- Shende and Markov, [CNOT-cost of Toffoli
  gates](https://arxiv.org/abs/0803.2316), for six-`CX` Toffoli/`CCZ`
  accounting.
- Google Quantum AI, [Weber quantum computer
  datasheet](https://quantumai.google/hardware/datasheet/weber.pdf), for
  25-ns physical one-qubit gates and zero-duration virtual `Z`.
- Rol et al., [40-ns superconducting `CZ`
  gate](https://arxiv.org/abs/1903.02492), for the superconducting `CZ`
  anchor.
- Bengtsson et al., [500-ns superconducting mid-circuit
  measurement](https://research.google/pubs/model-based-optimization-of-superconducting-qubit-readout/),
  for the superconducting `HMR` measurement component.
- Zhou et al., [superconducting reset including resonator photon
  depletion](https://www.nature.com/articles/s41467-021-26205-y), for the
  250-ns superconducting reset component.

The exact primitive values, derived formulas, rational scaled weights, and
source identifiers are stored with every versioned profile. Calibration updates
create new, independently reproducible leaderboards.
