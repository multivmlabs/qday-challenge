//! Frozen participant-facing circuit builder and track runner.

use crate::artifact::Artifact;
use crate::circuit::{
    BitId, LeaseId, Op, OperationType, QubitId, QubitOrBit, RegisterId, TableId, NO_BIT,
};
use crate::lease::{LeaseBook, LeaseError, LookupMeta};
use crate::table::{
    AffinePointEntry, DerivedView, OpaqueTableHandle, TableEntryType, TableError, TableExpr,
    TableSchema,
};
use crate::{
    CHALLENGE_NAME, CHALLENGE_VERSION, MAX_CLASSICAL_BITS, MAX_LIVE_QUBITS, OFFICIAL_TABLE_ENTRIES,
    OFFICIAL_WINDOW_BITS,
};
use alloy_primitives::U256;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Track {
    NeutralAtom,
    TrappedIon,
    Superconducting,
}

impl Track {
    pub const ALL: [Self; 3] = [Self::NeutralAtom, Self::TrappedIon, Self::Superconducting];

    pub const fn name(self) -> &'static str {
        match self {
            Self::NeutralAtom => "neutral-atom",
            Self::TrappedIon => "trapped-ion",
            Self::Superconducting => "superconducting",
        }
    }

    pub const fn profile_id(self) -> &'static str {
        match self {
            Self::NeutralAtom => "neutral-atom-relative-v1.0",
            Self::TrappedIon => "trapped-ion-qccd-relative-v1.0",
            Self::Superconducting => "superconducting-relative-v1.0",
        }
    }
}

impl std::fmt::Display for Track {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

impl FromStr for Track {
    type Err = BuildError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "neutral-atom" | "neutral_atom" | "neutral" => Ok(Self::NeutralAtom),
            "trapped-ion" | "trapped_ion" | "ion" => Ok(Self::TrappedIon),
            "superconducting" | "sc" => Ok(Self::Superconducting),
            _ => Err(BuildError::UnknownTrack(value.into())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurveParameters {
    pub modulus: U256,
    pub order: U256,
    pub a: U256,
    pub b: U256,
    pub generator_x: U256,
    pub generator_y: U256,
}

impl CurveParameters {
    pub fn secp256k1() -> Self {
        Self {
            modulus: hex_u256("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F"),
            order: hex_u256("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141"),
            a: U256::ZERO,
            b: U256::from(7),
            generator_x: hex_u256(
                "79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798",
            ),
            generator_y: hex_u256(
                "483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8",
            ),
        }
    }
}

fn hex_u256(value: &str) -> U256 {
    U256::from_str_radix(value, 16).expect("valid curve constant")
}

#[derive(Clone, Debug)]
pub struct WindowInstance<'a> {
    pub curve: &'a CurveParameters,
    pub window_bits: usize,
    pub base_table: OpaqueTableHandle<AffinePointEntry>,
    pub instance_id: [u8; 32],
}

#[derive(Clone, Copy, Debug)]
pub struct WindowRegisters<'a> {
    pub index: &'a [QubitId],
    pub target_x: &'a [QubitId],
    pub target_y: &'a [QubitId],
}

pub type BuildFn = for<'a> fn(
    &mut CircuitBuilder,
    &WindowInstance<'a>,
    &WindowRegisters<'a>,
) -> Result<(), BuildError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegisterKind {
    Qubit,
    Bit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegisterRole {
    PublicInputOutput,
    LookupOutput,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterDeclaration {
    pub id: RegisterId,
    pub name: String,
    pub kind: RegisterKind,
    pub role: RegisterRole,
    pub members: Vec<QubitOrBit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QubitLifetime {
    pub qubit: QubitId,
    pub allocated_at: usize,
    pub released_at: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableDeclaration {
    pub id: TableId,
    pub base: Option<TableId>,
    pub schema: TableSchema,
    pub expr: Option<TableExpr>,
}

#[derive(Clone, Debug)]
pub struct LookupLease {
    meta: LookupMeta,
    output: Vec<QubitId>,
}

impl LookupLease {
    pub fn output(&self) -> &[QubitId] {
        &self.output
    }
    pub fn id(&self) -> LeaseId {
        self.meta.lease
    }
}

/// Builder fields used by participant arithmetic are intentionally public only
/// where the original ECDSA.fail helper code needs observability. Mutating the
/// operation stream directly is still caught by trusted structural validation.
pub struct CircuitBuilder {
    pub ops: Vec<Op>,
    pub next_qubit: u32,
    pub next_bit: u32,
    pub next_register: u32,
    pub free_qubits: Vec<u32>,
    pub active_qubits: u32,
    pub peak_qubits: u32,
    pub peak_ops_idx: usize,
    pub peak_phase: &'static str,
    pub phase: &'static str,
    pub phase_transitions: Vec<(usize, &'static str)>,
    pub active_timeline: Vec<(usize, u32)>,
    pub phase_active_max: std::collections::BTreeMap<&'static str, u32>,
    pub phase_active_regions: Vec<(usize, &'static str, u32)>,
    pub current_phase_active_max: u32,

    track: Track,
    registers: Vec<RegisterDeclaration>,
    tables: Vec<TableDeclaration>,
    views: Vec<DerivedView>,
    lease_book: LeaseBook,
    lease_declarations: Vec<LookupMeta>,
    next_lease: u64,
    condition_stack: Vec<BitId>,
    allocated: BTreeSet<QubitId>,
    open_lifetime: Vec<Option<usize>>,
    lifetimes: Vec<QubitLifetime>,
}

impl Default for CircuitBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl CircuitBuilder {
    pub fn new() -> Self {
        Self::for_track(Track::NeutralAtom)
    }

    pub fn new_for_test() -> Self {
        Self::new()
    }

    pub fn for_track(track: Track) -> Self {
        Self {
            ops: Vec::new(),
            next_qubit: 0,
            next_bit: 0,
            next_register: 0,
            free_qubits: Vec::new(),
            active_qubits: 0,
            peak_qubits: 0,
            peak_ops_idx: 0,
            peak_phase: "init",
            phase: "init",
            phase_transitions: Vec::new(),
            active_timeline: Vec::new(),
            phase_active_max: std::collections::BTreeMap::new(),
            phase_active_regions: Vec::new(),
            current_phase_active_max: 0,
            track,
            registers: Vec::new(),
            tables: Vec::new(),
            views: Vec::new(),
            lease_book: LeaseBook::default(),
            lease_declarations: Vec::new(),
            next_lease: 0,
            condition_stack: Vec::new(),
            allocated: BTreeSet::new(),
            open_lifetime: Vec::new(),
            lifetimes: Vec::new(),
        }
    }

    pub fn track(&self) -> Track {
        self.track
    }
    pub fn current_ops_len(&self) -> usize {
        self.ops.len()
    }
    pub fn take_ops(&mut self) -> Vec<Op> {
        std::mem::take(&mut self.ops)
    }
    pub fn is_qubit_live(&self, qubit: QubitId) -> bool {
        self.allocated.contains(&qubit)
    }

    #[track_caller]
    pub fn push_op(&mut self, op: Op) {
        op.validate();
        self.ops.push(op);
    }

    pub fn alloc_qubit(&mut self) -> QubitId {
        assert!(
            (self.active_qubits as usize) < MAX_LIVE_QUBITS,
            "live-qubit limit exceeded"
        );
        let qubit = if let Some(id) = self.free_qubits.pop() {
            QubitId(id.into())
        } else {
            let id = self.next_qubit;
            self.next_qubit += 1;
            self.open_lifetime.push(None);
            QubitId(id.into())
        };
        assert!(
            self.allocated.insert(qubit),
            "allocator returned a live qubit"
        );
        self.open_lifetime[qubit.0 as usize] = Some(self.ops.len());
        self.active_qubits += 1;
        self.record_phase_active();
        if self.active_qubits > self.peak_qubits {
            self.peak_qubits = self.active_qubits;
            self.peak_ops_idx = self.ops.len();
            self.peak_phase = self.phase;
        }
        qubit
    }

    pub fn alloc_qubits(&mut self, count: usize) -> Vec<QubitId> {
        (0..count).map(|_| self.alloc_qubit()).collect()
    }

    pub fn alloc_bit(&mut self) -> BitId {
        assert!(
            (self.next_bit as usize) < MAX_CLASSICAL_BITS,
            "classical-bit limit exceeded"
        );
        let bit = BitId(self.next_bit.into());
        self.next_bit += 1;
        bit
    }

    pub fn alloc_bits(&mut self, count: usize) -> Vec<BitId> {
        (0..count).map(|_| self.alloc_bit()).collect()
    }

    pub fn free_zero(&mut self, qubit: QubitId) {
        self.release_qubit(qubit);
    }
    pub fn free(&mut self, qubit: QubitId) {
        self.r(qubit);
        self.release_qubit(qubit);
    }
    pub fn free_vec(&mut self, qubits: &[QubitId]) {
        for &qubit in qubits {
            self.free(qubit);
        }
    }

    fn release_qubit(&mut self, qubit: QubitId) {
        assert!(
            !self.registers.iter().any(|register| {
                register.role == RegisterRole::PublicInputOutput
                    && register.members.contains(&QubitOrBit::Qubit(qubit))
            }),
            "public input/output q{} must remain live",
            qubit.0,
        );
        assert!(
            self.allocated.remove(&qubit),
            "double-free or unknown qubit q{}",
            qubit.0
        );
        let start = self.open_lifetime[qubit.0 as usize]
            .take()
            .expect("missing lifetime start");
        self.lifetimes.push(QubitLifetime {
            qubit,
            allocated_at: start,
            released_at: Some(self.ops.len()),
        });
        self.free_qubits
            .push(qubit.0.try_into().expect("qubit id fits u32"));
        self.active_qubits -= 1;
        self.record_active_timeline();
    }

    pub fn reacquire(&mut self, qubit: QubitId) {
        let position = self
            .free_qubits
            .iter()
            .position(|id| u64::from(*id) == qubit.0)
            .expect("reacquire requires a free qubit");
        self.free_qubits.swap_remove(position);
        assert!(self.allocated.insert(qubit));
        self.open_lifetime[qubit.0 as usize] = Some(self.ops.len());
        self.active_qubits += 1;
        self.record_phase_active();
        if self.active_qubits > self.peak_qubits {
            self.peak_qubits = self.active_qubits;
            self.peak_ops_idx = self.ops.len();
            self.peak_phase = self.phase;
        }
    }

    pub fn reacquire_vec(&mut self, qubits: &[QubitId]) {
        for &qubit in qubits {
            self.reacquire(qubit);
        }
    }

    /// Temporarily returns a known-zero qubit to the allocator without emitting
    /// a reset. Used by the participant-side TrailMix lending scheduler.
    pub fn loan_zero_qubit(&mut self, qubit: QubitId) {
        self.release_qubit(qubit);
    }

    pub fn reclaim_zero_qubit(&mut self, qubit: QubitId) {
        self.reacquire(qubit);
    }

    pub fn declare_qubit_register(&mut self, qubits: &[QubitId]) -> RegisterId {
        self.declare_register(
            "internal",
            RegisterKind::Qubit,
            RegisterRole::Internal,
            qubits.iter().copied().map(QubitOrBit::Qubit).collect(),
        )
    }

    pub fn declare_bit_register(&mut self, bits: &[BitId]) -> RegisterId {
        self.declare_register(
            "internal",
            RegisterKind::Bit,
            RegisterRole::Internal,
            bits.iter().copied().map(QubitOrBit::Bit).collect(),
        )
    }

    fn declare_register(
        &mut self,
        name: impl Into<String>,
        kind: RegisterKind,
        role: RegisterRole,
        members: Vec<QubitOrBit>,
    ) -> RegisterId {
        let id = RegisterId(self.next_register.into());
        self.next_register += 1;
        for member in &members {
            let mut op = Op::empty();
            op.kind = OperationType::AppendToRegister;
            match member {
                QubitOrBit::Qubit(qubit) => op.q_target = *qubit,
                QubitOrBit::Bit(bit) => op.c_target = *bit,
            }
            op.r_target = id;
            self.push_op(op);
        }
        let mut op = Op::empty();
        op.kind = OperationType::Register;
        op.r_target = id;
        self.push_op(op);
        self.registers.push(RegisterDeclaration {
            id,
            name: name.into(),
            kind,
            role,
            members,
        });
        id
    }

    fn declare_base_table(&mut self, schema: TableSchema) -> OpaqueTableHandle<AffinePointEntry> {
        let id = TableId(self.tables.len() as u64);
        self.tables.push(TableDeclaration {
            id,
            base: None,
            schema,
            expr: None,
        });
        OpaqueTableHandle::new(id, schema)
    }

    pub fn derive_table<T>(
        &mut self,
        base: OpaqueTableHandle<T>,
        expr: TableExpr,
    ) -> Result<OpaqueTableHandle<AffinePointEntry>, BuildError> {
        let declaration = self
            .tables
            .iter()
            .find(|table| table.id == base.id())
            .ok_or(TableError::UnknownTable(base.id().0))?;
        if declaration.base.is_some() || declaration.schema.entry_type != TableEntryType::Affine {
            return Err(TableError::DerivedBaseMustBeAffine.into());
        }
        let width = expr.output_qubits()?;
        let schema = TableSchema {
            window_bits: base.schema().window_bits,
            entries: base.schema().entries,
            entry_qubits: width,
            entry_type: if width == 512 {
                TableEntryType::Affine
            } else {
                TableEntryType::FieldTuple
            },
        };
        let id = TableId(self.tables.len() as u64);
        self.tables.push(TableDeclaration {
            id,
            base: Some(base.id()),
            schema,
            expr: Some(expr.clone()),
        });
        self.views.push(DerivedView {
            id,
            base: base.id(),
            expr,
            schema,
        });
        Ok(OpaqueTableHandle::new(id, schema))
    }

    pub fn lookup<T>(
        &mut self,
        table: OpaqueTableHandle<T>,
        index: &[QubitId],
    ) -> Result<LookupLease, BuildError> {
        if index.len() != table.schema().window_bits {
            return Err(BuildError::IndexWidth {
                expected: table.schema().window_bits,
                actual: index.len(),
            });
        }
        let index_register = self
            .find_qubit_register(index)
            .ok_or(BuildError::UndeclaredIndexRegister)?;
        let output = self.alloc_qubits(table.schema().entry_qubits);
        let output_register = self.declare_register(
            format!("lookup_l{}", self.next_lease),
            RegisterKind::Qubit,
            RegisterRole::LookupOutput,
            output.iter().copied().map(QubitOrBit::Qubit).collect(),
        );
        let lease = LeaseId(self.next_lease);
        self.next_lease += 1;
        let meta = LookupMeta {
            lease,
            table: table.id(),
            index_register,
            output_register,
            condition: NO_BIT,
            condition_stack: self.condition_stack.clone(),
        };
        self.lease_book.open(meta.clone())?;
        self.lease_declarations.push(meta.clone());
        let mut op = Op::empty();
        op.kind = OperationType::Lookup;
        op.r_target = index_register;
        op.r_target2 = output_register;
        op.table = table.id();
        op.lease = lease;
        self.push_op(op);
        Ok(LookupLease { meta, output })
    }

    pub fn unlookup(&mut self, lease: LookupLease) -> Result<(), BuildError> {
        let meta = self
            .lease_book
            .consume(lease.meta.lease, NO_BIT, &self.condition_stack)?;
        if meta != lease.meta {
            return Err(BuildError::LeaseObjectMismatch(meta.lease));
        }
        let mut op = Op::empty();
        op.kind = OperationType::Unlookup;
        op.lease = meta.lease;
        self.push_op(op);
        for qubit in lease.output {
            self.release_qubit(qubit);
        }
        Ok(())
    }

    fn find_qubit_register(&self, qubits: &[QubitId]) -> Option<RegisterId> {
        self.registers.iter().find_map(|register| {
            let matches = register.members.len() == qubits.len()
                && register
                    .members
                    .iter()
                    .zip(qubits)
                    .all(|(member, qubit)| *member == QubitOrBit::Qubit(*qubit));
            matches.then_some(register.id)
        })
    }

    pub fn neg(&mut self) {
        self.simple_op(OperationType::Neg, &[]);
    }
    pub fn x(&mut self, target: QubitId) {
        self.simple_op(OperationType::X, &[target]);
    }
    pub fn z(&mut self, target: QubitId) {
        self.simple_op(OperationType::Z, &[target]);
    }
    pub fn cx(&mut self, control: QubitId, target: QubitId) {
        self.simple_op(OperationType::CX, &[control, target]);
    }
    pub fn cz(&mut self, left: QubitId, right: QubitId) {
        if left == right {
            self.z(left)
        } else {
            self.simple_op(OperationType::CZ, &[left, right]);
        }
    }
    pub fn swap(&mut self, left: QubitId, right: QubitId) {
        if left != right {
            self.simple_op(OperationType::Swap, &[left, right]);
        }
    }
    pub fn ccx(&mut self, left: QubitId, right: QubitId, target: QubitId) {
        if left == right {
            if left != target {
                self.cx(left, target);
            }
        } else {
            self.simple_op(OperationType::CCX, &[left, right, target]);
        }
    }
    pub fn ccz(&mut self, left: QubitId, middle: QubitId, right: QubitId) {
        self.simple_op(OperationType::CCZ, &[left, middle, right]);
    }
    pub fn r(&mut self, target: QubitId) {
        self.simple_op(OperationType::R, &[target]);
    }
    pub fn hmr(&mut self, target: QubitId, result: BitId) {
        let mut op = self.gate_op(OperationType::Hmr, &[target]);
        op.c_target = result;
        self.push_op(op);
    }

    fn simple_op(&mut self, kind: OperationType, qubits: &[QubitId]) {
        let op = self.gate_op(kind, qubits);
        self.push_op(op);
    }

    fn gate_op(&self, kind: OperationType, qubits: &[QubitId]) -> Op {
        for qubit in qubits {
            assert!(
                self.allocated.contains(qubit),
                "use of non-live q{}",
                qubit.0
            );
        }
        let mut op = Op::empty();
        op.kind = kind;
        match qubits {
            [] => {}
            [target] => op.q_target = *target,
            [control, target] => {
                op.q_control1 = *control;
                op.q_target = *target;
            }
            [control2, control1, target] => {
                op.q_control2 = *control2;
                op.q_control1 = *control1;
                op.q_target = *target;
            }
            _ => panic!("unsupported gate arity"),
        }
        op
    }

    pub fn x_if(&mut self, target: QubitId, condition: BitId) {
        let mut op = self.gate_op(OperationType::X, &[target]);
        op.c_condition = condition;
        self.push_op(op);
    }
    pub fn z_if(&mut self, target: QubitId, condition: BitId) {
        let mut op = self.gate_op(OperationType::Z, &[target]);
        op.c_condition = condition;
        self.push_op(op);
    }
    pub fn cz_if(&mut self, left: QubitId, right: QubitId, condition: BitId) {
        let mut op = self.gate_op(OperationType::CZ, &[left, right]);
        op.c_condition = condition;
        self.push_op(op);
    }

    pub fn bit_store0(&mut self, target: BitId) {
        self.bit_op(OperationType::BitStore0, target);
    }
    pub fn bit_store1(&mut self, target: BitId) {
        self.bit_op(OperationType::BitStore1, target);
    }
    pub fn bit_invert(&mut self, target: BitId) {
        self.bit_op(OperationType::BitInvert, target);
    }
    fn bit_op(&mut self, kind: OperationType, target: BitId) {
        assert!(target.0 < u64::from(self.next_bit));
        let mut op = Op::empty();
        op.kind = kind;
        op.c_target = target;
        self.push_op(op);
    }
    pub fn bit_copy(&mut self, destination: BitId, source: BitId) {
        self.bit_store0(destination);
        self.push_condition(source);
        self.bit_store1(destination);
        self.pop_condition();
    }
    pub fn bit_xor_into(&mut self, destination: BitId, source: BitId) {
        self.push_condition(source);
        self.bit_invert(destination);
        self.pop_condition();
    }
    pub fn bit_and_xor_into(&mut self, destination: BitId, left: BitId, right: BitId) {
        self.push_condition(left);
        self.push_condition(right);
        self.bit_invert(destination);
        self.pop_condition();
        self.pop_condition();
    }

    pub fn push_condition(&mut self, condition: BitId) {
        assert!(condition.0 < u64::from(self.next_bit));
        self.condition_stack.push(condition);
        let mut op = Op::empty();
        op.kind = OperationType::PushCondition;
        op.c_condition = condition;
        self.push_op(op);
    }
    pub fn pop_condition(&mut self) {
        self.condition_stack
            .pop()
            .expect("unbalanced pop_condition");
        let mut op = Op::empty();
        op.kind = OperationType::PopCondition;
        self.push_op(op);
    }

    /// Emit a controlled form of an ordinary arithmetic block. Measurement and
    /// reset instructions remain unconditional: on the inactive branch every
    /// arithmetic scratch qubit stays zero, while all quantum feed-forward gates
    /// are additionally controlled by `control`.
    pub fn quantum_controlled(
        &mut self,
        control: QubitId,
        body: impl FnOnce(&mut Self) -> Result<(), BuildError>,
    ) -> Result<(), BuildError> {
        let decomposition_scratch = self.alloc_qubit();
        let start = self.ops.len();
        body(self)?;
        let old_end = self.ops.len();
        let source: Vec<Op> = self.ops.drain(start..).collect();
        let mut rewritten_offsets = Vec::with_capacity(source.len() + 1);
        rewritten_offsets.push(0);
        for op in source {
            self.emit_quantum_controlled_op(control, decomposition_scratch, op)?;
            rewritten_offsets.push(self.ops.len() - start);
        }
        self.remap_captured_positions(start, old_end, &rewritten_offsets);
        self.free_zero(decomposition_scratch);
        Ok(())
    }

    /// Allocations and releases happen while the uncontrolled body is being
    /// captured. Rewriting a two- or three-qubit gate may expand it into three
    /// operations, so every captured operation position must be translated to
    /// the final stream before the artifact is frozen.
    fn remap_captured_positions(
        &mut self,
        start: usize,
        old_end: usize,
        rewritten_offsets: &[usize],
    ) {
        let remap = |position: &mut usize| {
            if (start..=old_end).contains(position) {
                *position = start + rewritten_offsets[*position - start];
            }
        };

        for lifetime in &mut self.lifetimes {
            remap(&mut lifetime.allocated_at);
            if let Some(released_at) = &mut lifetime.released_at {
                remap(released_at);
            }
        }
        for allocated_at in self.open_lifetime.iter_mut().flatten() {
            remap(allocated_at);
        }
        for (position, _) in &mut self.phase_transitions {
            remap(position);
        }
        for (position, _) in &mut self.active_timeline {
            remap(position);
        }
        for (position, _, _) in &mut self.phase_active_regions {
            remap(position);
        }
        remap(&mut self.peak_ops_idx);
    }

    fn emit_quantum_controlled_op(
        &mut self,
        control: QubitId,
        scratch: QubitId,
        op: Op,
    ) -> Result<(), BuildError> {
        let conditioned = |mut replacement: Op| {
            replacement.c_condition = op.c_condition;
            replacement
        };
        let emit = |builder: &mut Self, replacement: Op| builder.push_op(conditioned(replacement));
        let gate = |kind, qubits: &[QubitId]| {
            let mut replacement = Op::empty();
            replacement.kind = kind;
            match qubits {
                [target] => replacement.q_target = *target,
                [left, target] => {
                    replacement.q_control1 = *left;
                    replacement.q_target = *target;
                }
                [left, middle, target] => {
                    replacement.q_control2 = *left;
                    replacement.q_control1 = *middle;
                    replacement.q_target = *target;
                }
                _ => unreachable!(),
            }
            replacement
        };
        match op.kind {
            OperationType::Neg => emit(self, gate(OperationType::Z, &[control])),
            OperationType::X => emit(self, gate(OperationType::CX, &[control, op.q_target])),
            OperationType::Z => emit(self, gate(OperationType::CZ, &[control, op.q_target])),
            OperationType::CX => emit(
                self,
                gate(OperationType::CCX, &[control, op.q_control1, op.q_target]),
            ),
            OperationType::CZ => emit(
                self,
                gate(OperationType::CCZ, &[control, op.q_control1, op.q_target]),
            ),
            OperationType::Swap => {
                emit(self, gate(OperationType::CX, &[op.q_target, op.q_control1]));
                emit(
                    self,
                    gate(OperationType::CCX, &[control, op.q_control1, op.q_target]),
                );
                emit(self, gate(OperationType::CX, &[op.q_target, op.q_control1]));
            }
            OperationType::CCX | OperationType::CCZ => {
                emit(
                    self,
                    gate(OperationType::CCX, &[control, op.q_control2, scratch]),
                );
                emit(self, gate(op.kind, &[scratch, op.q_control1, op.q_target]));
                emit(
                    self,
                    gate(OperationType::CCX, &[control, op.q_control2, scratch]),
                );
            }
            OperationType::R
            | OperationType::Hmr
            | OperationType::BitInvert
            | OperationType::BitStore0
            | OperationType::BitStore1
            | OperationType::PushCondition
            | OperationType::PopCondition
            | OperationType::Register
            | OperationType::AppendToRegister
            | OperationType::DebugPrint => self.push_op(op),
            OperationType::Lookup | OperationType::Unlookup => {
                return Err(BuildError::ControlledLookup)
            }
        }
        Ok(())
    }

    pub fn set_phase(&mut self, phase: &'static str) {
        self.close_phase_active_region();
        self.phase = phase;
        self.phase_transitions.push((self.ops.len(), phase));
    }
    pub fn record_active_timeline(&mut self) {
        self.active_timeline
            .push((self.ops.len(), self.active_qubits));
    }
    pub fn record_phase_active(&mut self) {
        self.record_active_timeline();
        let entry = self.phase_active_max.entry(self.phase).or_default();
        *entry = (*entry).max(self.active_qubits);
        self.current_phase_active_max = self.current_phase_active_max.max(self.active_qubits);
    }
    pub fn close_phase_active_region(&mut self) {
        if self.current_phase_active_max != 0 {
            self.phase_active_regions.push((
                self.ops.len(),
                self.phase,
                self.current_phase_active_max,
            ));
            self.current_phase_active_max = 0;
        }
    }
    pub fn b0_on_free(&mut self, _qubit: u64) {}
    pub fn b0_finalize(&mut self) {}

    fn finish_lifetimes(&mut self) {
        for &qubit in &self.allocated {
            if let Some(start) = self.open_lifetime[qubit.0 as usize] {
                self.lifetimes.push(QubitLifetime {
                    qubit,
                    allocated_at: start,
                    released_at: None,
                });
            }
        }
        self.lifetimes
            .sort_by_key(|lifetime| (lifetime.qubit, lifetime.allocated_at));
    }

    fn freeze(
        mut self,
        curve: CurveParameters,
        schema: TableSchema,
        instance_id: [u8; 32],
    ) -> Result<Artifact, BuildError> {
        if !self.condition_stack.is_empty() {
            return Err(BuildError::UnbalancedConditionStack);
        }
        self.lease_book.finish()?;
        self.finish_lifetimes();
        Ok(Artifact::new(
            self.track,
            curve,
            schema,
            instance_id,
            self.registers,
            self.tables,
            self.lease_declarations,
            self.lifetimes,
            self.ops,
            self.peak_qubits as usize,
        ))
    }
}

pub fn build_artifact(track: Track, build: BuildFn) -> Result<Artifact, BuildError> {
    let window_bits = std::env::var("HARDWARE_WINDOW_BITS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(OFFICIAL_WINDOW_BITS);
    if !(1..=OFFICIAL_WINDOW_BITS).contains(&window_bits) {
        return Err(BuildError::UnsupportedWindow(window_bits));
    }
    let entries = if window_bits == OFFICIAL_WINDOW_BITS {
        OFFICIAL_TABLE_ENTRIES
    } else {
        1usize << window_bits
    };
    let schema = TableSchema {
        window_bits,
        entries,
        entry_qubits: 512,
        entry_type: TableEntryType::Affine,
    };
    schema.validate()?;
    let curve = CurveParameters::secp256k1();
    let instance_id = compute_instance_id(&curve, &schema);
    let mut builder = CircuitBuilder::for_track(track);
    let index = builder.alloc_qubits(window_bits);
    builder.declare_register(
        "index",
        RegisterKind::Qubit,
        RegisterRole::PublicInputOutput,
        index.iter().copied().map(QubitOrBit::Qubit).collect(),
    );
    let target_x = builder.alloc_qubits(256);
    builder.declare_register(
        "target_x",
        RegisterKind::Qubit,
        RegisterRole::PublicInputOutput,
        target_x.iter().copied().map(QubitOrBit::Qubit).collect(),
    );
    let target_y = builder.alloc_qubits(256);
    builder.declare_register(
        "target_y",
        RegisterKind::Qubit,
        RegisterRole::PublicInputOutput,
        target_y.iter().copied().map(QubitOrBit::Qubit).collect(),
    );
    let base_table = builder.declare_base_table(schema);
    let instance = WindowInstance {
        curve: &curve,
        window_bits,
        base_table,
        instance_id,
    };
    let registers = WindowRegisters {
        index: &index,
        target_x: &target_x,
        target_y: &target_y,
    };
    build(&mut builder, &instance, &registers)?;
    builder.freeze(curve, schema, instance_id)
}

pub fn build_circuit(track: Track, build: BuildFn) -> Result<(), BuildError> {
    let artifact = build_artifact(track, build)?;
    crate::verify::validate_artifact(&artifact)?;
    let path = std::env::var("ARTIFACT_PATH").unwrap_or_else(|_| "artifact.bin".into());
    artifact.write_to_path(Path::new(&path))?;
    println!(
        "built {} artifact: {} ops, {} peak qubits -> {}",
        track,
        artifact.operations.len(),
        artifact.peak_qubits,
        path,
    );
    Ok(())
}

pub fn compute_instance_id(curve: &CurveParameters, schema: &TableSchema) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"hardware-window-instance-v1\0");
    hasher.update(CHALLENGE_NAME.as_bytes());
    hasher.update(CHALLENGE_VERSION.as_bytes());
    for value in [
        curve.modulus,
        curve.order,
        curve.a,
        curve.b,
        curve.generator_x,
        curve.generator_y,
    ] {
        hasher.update(value.to_le_bytes::<32>());
    }
    hasher.update((schema.window_bits as u64).to_le_bytes());
    hasher.update((schema.entries as u64).to_le_bytes());
    hasher.update((schema.entry_qubits as u64).to_le_bytes());
    hasher.update([match schema.entry_type {
        TableEntryType::Affine => 0,
        TableEntryType::Infinity => 1,
        TableEntryType::FieldTuple => 2,
    }]);
    hasher.finalize().into()
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("unknown hardware track '{0}'")]
    UnknownTrack(String),
    #[error("window width {0} is unsupported")]
    UnsupportedWindow(usize),
    #[error("lookup index width mismatch: expected {expected}, got {actual}")]
    IndexWidth { expected: usize, actual: usize },
    #[error("lookup index must be a declared register")]
    UndeclaredIndexRegister,
    #[error("lookup lease object l{} does not match its declaration", .0.0)]
    LeaseObjectMismatch(LeaseId),
    #[error("LOOKUP/UNLOOKUP cannot occur inside a quantum-controlled arithmetic scope")]
    ControlledLookup,
    #[error("condition stack is unbalanced at the end of build")]
    UnbalancedConditionStack,
    #[error(transparent)]
    Table(#[from] TableError),
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error(transparent)]
    Artifact(#[from] crate::artifact::ArtifactError),
    #[error(transparent)]
    Validation(#[from] crate::verify::ValidationError),
    #[error("submission build failed: {0}")]
    Submission(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toy(
        builder: &mut CircuitBuilder,
        instance: &WindowInstance<'_>,
        registers: &WindowRegisters<'_>,
    ) -> Result<(), BuildError> {
        let lease = builder.lookup(instance.base_table, registers.index)?;
        assert_eq!(lease.output().len(), 512);
        builder.unlookup(lease)
    }

    #[test]
    fn fixed_registers_and_lookup_are_built() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "2");
        let artifact = build_artifact(Track::NeutralAtom, toy).unwrap();
        std::env::remove_var("HARDWARE_WINDOW_BITS");
        assert_eq!(
            &artifact.registers[..3]
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            &["index", "target_x", "target_y"]
        );
        assert!(artifact
            .operations
            .iter()
            .any(|op| op.kind == OperationType::Lookup));
        assert!(artifact
            .operations
            .iter()
            .any(|op| op.kind == OperationType::Unlookup));
        assert_eq!(artifact.peak_qubits, 2 + 512 + 512);
    }
}
