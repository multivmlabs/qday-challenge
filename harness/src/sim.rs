//! 64-lane bit-sliced evaluator, including lazy abstract table access.

use crate::artifact::Artifact;
use crate::circuit::{
    BitId, LeaseId, Op, OperationType, QubitId, QubitOrBit, RegisterId, TableId, NO_BIT,
};
use crate::table_binding::{ResolvedValue, TableResolver, TableSeed};
use alloy_primitives::U256;
use sha3::digest::XofReader;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimStats {
    pub ordinary: [u64; OperationType::COUNT],
    pub forward_lookups: u64,
}

impl Default for SimStats {
    fn default() -> Self {
        Self {
            ordinary: [0; OperationType::COUNT],
            forward_lookups: 0,
        }
    }
}

#[derive(Clone, Debug)]
struct RuntimeLease {
    table: TableId,
    index_register: RegisterId,
    output_register: RegisterId,
    indices: [u32; 64],
    lanes: u64,
}

pub struct Simulator<'a, R: XofReader> {
    pub phase: u64,
    pub qubits: Vec<u64>,
    pub bits: Vec<u64>,
    pub stats: SimStats,
    pub ancilla_failures: u64,
    pub xof: &'a mut R,
    registers: Vec<Vec<QubitOrBit>>,
    resolver: Option<TableResolver>,
    table_seeds: [TableSeed; 64],
    leases: HashMap<LeaseId, RuntimeLease>,
    releases: Vec<(usize, Vec<QubitId>)>,
}

impl<'a, R: XofReader> Simulator<'a, R> {
    pub fn new(num_qubits: usize, num_bits: usize, xof: &'a mut R) -> Self {
        Self {
            phase: 0,
            qubits: vec![0; num_qubits],
            bits: vec![0; num_bits],
            stats: SimStats::default(),
            ancilla_failures: 0,
            xof,
            registers: Vec::new(),
            resolver: None,
            table_seeds: [[0; 32]; 64],
            leases: HashMap::new(),
            releases: Vec::new(),
        }
    }

    pub fn for_artifact(artifact: &Artifact, table_seeds: [TableSeed; 64], xof: &'a mut R) -> Self {
        let num_qubits = artifact
            .qubit_lifetimes
            .iter()
            .map(|lifetime| lifetime.qubit.0 + 1)
            .chain(
                artifact
                    .registers
                    .iter()
                    .flat_map(|register| register.members.iter())
                    .filter_map(|member| {
                        if let QubitOrBit::Qubit(qubit) = member {
                            Some(qubit.0 + 1)
                        } else {
                            None
                        }
                    }),
            )
            .max()
            .unwrap_or(0) as usize;
        let num_bits = artifact
            .registers
            .iter()
            .flat_map(|register| register.members.iter())
            .filter_map(|member| {
                if let QubitOrBit::Bit(bit) = member {
                    Some(bit.0 + 1)
                } else {
                    None
                }
            })
            .chain(
                artifact
                    .operations
                    .iter()
                    .flat_map(|operation| [operation.c_target, operation.c_condition])
                    .filter(|bit| *bit != NO_BIT)
                    .map(|bit| bit.0 + 1),
            )
            .max()
            .unwrap_or(0) as usize;
        let max_register = artifact
            .registers
            .iter()
            .map(|register| register.id.0)
            .max()
            .unwrap_or(0) as usize;
        let mut registers = vec![Vec::new(); max_register.saturating_add(1)];
        for register in &artifact.registers {
            registers[register.id.0 as usize] = register.members.clone();
        }
        let mut releases: BTreeMap<usize, Vec<QubitId>> = BTreeMap::new();
        for lifetime in &artifact.qubit_lifetimes {
            if let Some(end) = lifetime.released_at {
                releases.entry(end).or_default().push(lifetime.qubit);
            }
        }
        Self {
            phase: 0,
            qubits: vec![0; num_qubits],
            bits: vec![0; num_bits],
            stats: SimStats::default(),
            ancilla_failures: 0,
            xof,
            registers,
            resolver: Some(TableResolver::new(artifact.curve, &artifact.tables)),
            table_seeds,
            leases: HashMap::new(),
            releases: releases.into_iter().collect(),
        }
    }

    #[inline(always)]
    pub fn qubit(&self, id: QubitId) -> u64 {
        self.qubits[id.0 as usize]
    }
    #[inline(always)]
    pub fn qubit_mut(&mut self, id: QubitId) -> &mut u64 {
        &mut self.qubits[id.0 as usize]
    }
    #[inline(always)]
    pub fn bit(&self, id: BitId) -> u64 {
        self.bits[id.0 as usize]
    }
    #[inline(always)]
    pub fn bit_mut(&mut self, id: BitId) -> &mut u64 {
        &mut self.bits[id.0 as usize]
    }

    pub fn clear_for_batch(&mut self) {
        self.qubits.fill(0);
        self.bits.fill(0);
        self.phase = 0;
        self.stats = SimStats::default();
        self.ancilla_failures = 0;
        self.leases.clear();
    }
    pub fn clear_for_shot(&mut self) {
        self.clear_for_batch();
    }

    pub fn apply_iter<'b>(&mut self, operations: impl Iterator<Item = &'b Op>) {
        self.try_apply_iter(operations).expect("simulation failed")
    }

    pub fn try_apply_iter<'b>(
        &mut self,
        operations: impl Iterator<Item = &'b Op>,
    ) -> Result<(), SimError> {
        let mut condition_stack = Vec::new();
        let mut base_condition = u64::MAX;
        let mut release_cursor = 0usize;
        for (operation_index, operation) in operations.enumerate() {
            let mut condition = base_condition;
            if operation.c_condition != NO_BIT {
                condition &= self.bit(operation.c_condition);
            }
            let executed = condition.count_ones() as u64;
            if !matches!(
                operation.kind,
                OperationType::Lookup
                    | OperationType::Unlookup
                    | OperationType::Register
                    | OperationType::AppendToRegister
                    | OperationType::DebugPrint
            ) {
                self.stats.ordinary[operation.kind as usize] += executed;
            }

            let release_mask = if self
                .releases
                .get(release_cursor)
                .is_some_and(|(boundary, _)| *boundary == operation_index + 1)
            {
                let released = self.releases[release_cursor].1.clone();
                release_cursor += 1;
                released
            } else {
                Vec::new()
            };

            match operation.kind {
                OperationType::CCX => {
                    let value = condition
                        & self.qubit(operation.q_control1)
                        & self.qubit(operation.q_control2);
                    *self.qubit_mut(operation.q_target) ^= value;
                }
                OperationType::CX => {
                    let value = condition & self.qubit(operation.q_control1);
                    *self.qubit_mut(operation.q_target) ^= value;
                }
                OperationType::Swap => {
                    let left = self.qubit(operation.q_control1);
                    let right = self.qubit(operation.q_target);
                    let difference = condition & (left ^ right);
                    *self.qubit_mut(operation.q_control1) ^= difference;
                    *self.qubit_mut(operation.q_target) ^= difference;
                }
                OperationType::X => *self.qubit_mut(operation.q_target) ^= condition,
                OperationType::CCZ => {
                    self.phase ^= condition
                        & self.qubit(operation.q_target)
                        & self.qubit(operation.q_control1)
                        & self.qubit(operation.q_control2);
                }
                OperationType::CZ => {
                    self.phase ^= condition
                        & self.qubit(operation.q_target)
                        & self.qubit(operation.q_control1);
                }
                OperationType::Z => self.phase ^= condition & self.qubit(operation.q_target),
                OperationType::Neg => self.phase ^= condition,
                OperationType::Hmr => {
                    let random = self.random_word();
                    *self.bit_mut(operation.c_target) &= !condition;
                    *self.bit_mut(operation.c_target) ^= random & condition;
                    self.phase ^= self.qubit(operation.q_target) & random & condition;
                    *self.qubit_mut(operation.q_target) &= !condition;
                }
                OperationType::R => {
                    let random = self.random_word();
                    self.phase ^= self.qubit(operation.q_target) & random & condition;
                    *self.qubit_mut(operation.q_target) &= !condition;
                }
                OperationType::BitInvert => *self.bit_mut(operation.c_target) ^= condition,
                OperationType::BitStore0 => *self.bit_mut(operation.c_target) &= !condition,
                OperationType::BitStore1 => *self.bit_mut(operation.c_target) |= condition,
                OperationType::PushCondition => {
                    condition_stack.push(base_condition);
                    base_condition &= self.bit(operation.c_condition);
                }
                OperationType::PopCondition => {
                    base_condition = condition_stack.pop().ok_or(SimError::ConditionUnderflow)?;
                }
                OperationType::Lookup => self.apply_lookup(operation, condition)?,
                OperationType::Unlookup => self.apply_unlookup(operation, condition)?,
                OperationType::AppendToRegister
                | OperationType::Register
                | OperationType::DebugPrint => {}
            }
            // A lifetime release is an all-lane cleanup obligation. Check it
            // after the operation at that boundary (so an explicit R may
            // demolish/reset a qubit), independent of the operation's branch.
            for qubit in &release_mask {
                self.ancilla_failures |= self.qubit(*qubit);
            }
        }
        if !condition_stack.is_empty() {
            return Err(SimError::UnbalancedConditions);
        }
        if !self.leases.is_empty() {
            return Err(SimError::DanglingLeases(
                self.leases.keys().copied().collect(),
            ));
        }
        Ok(())
    }

    fn random_word(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.xof.read(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn apply_lookup(&mut self, operation: &Op, lanes: u64) -> Result<(), SimError> {
        if self.leases.contains_key(&operation.lease) {
            return Err(SimError::DuplicateLease(operation.lease));
        }
        let index_register = self.register(operation.r_target)?.to_vec();
        let output_register = self.register(operation.r_target2)?.to_vec();
        let mut indices = [0u32; 64];
        for (lane, index_slot) in indices.iter_mut().enumerate() {
            if ((lanes >> lane) & 1) == 0 {
                continue;
            }
            let index = self.get_small_register(&index_register, lane)?;
            *index_slot = index;
            let value = self
                .resolver
                .as_mut()
                .ok_or(SimError::NoResolver)?
                .resolve(self.table_seeds[lane], operation.table, index)
                .map_err(|error| SimError::Table(error.to_string()))?;
            if value.width_bits != output_register.len() {
                return Err(SimError::LookupWidth {
                    expected: output_register.len(),
                    actual: value.width_bits,
                });
            }
            self.xor_value(&output_register, &value, lane)?;
        }
        self.stats.forward_lookups += lanes.count_ones() as u64;
        self.leases.insert(
            operation.lease,
            RuntimeLease {
                table: operation.table,
                index_register: operation.r_target,
                output_register: operation.r_target2,
                indices,
                lanes,
            },
        );
        Ok(())
    }

    fn apply_unlookup(&mut self, operation: &Op, lanes: u64) -> Result<(), SimError> {
        let lease = self
            .leases
            .remove(&operation.lease)
            .ok_or(SimError::UnknownLease(operation.lease))?;
        if lease.lanes != lanes {
            return Err(SimError::LeaseLaneMismatch {
                lease: operation.lease,
                expected: lease.lanes,
                actual: lanes,
            });
        }
        let index_register = self.register(lease.index_register)?.to_vec();
        let output_register = self.register(lease.output_register)?.to_vec();
        for lane in 0..64 {
            if ((lanes >> lane) & 1) == 0 {
                continue;
            }
            let current_index = self.get_small_register(&index_register, lane)?;
            if current_index != lease.indices[lane] {
                return Err(SimError::IndexChanged {
                    lease: operation.lease,
                    lane,
                    expected: lease.indices[lane],
                    actual: current_index,
                });
            }
            let value = self
                .resolver
                .as_mut()
                .ok_or(SimError::NoResolver)?
                .resolve(self.table_seeds[lane], lease.table, lease.indices[lane])
                .map_err(|error| SimError::Table(error.to_string()))?;
            self.xor_value(&output_register, &value, lane)?;
            if self.register_nonzero(&output_register, lane)? {
                self.ancilla_failures |= 1u64 << lane;
            }
        }
        Ok(())
    }

    fn register(&self, id: RegisterId) -> Result<&[QubitOrBit], SimError> {
        self.registers
            .get(id.0 as usize)
            .map(Vec::as_slice)
            .ok_or(SimError::UnknownRegister(id))
    }

    fn get_small_register(&self, register: &[QubitOrBit], lane: usize) -> Result<u32, SimError> {
        if register.len() > 32 {
            return Err(SimError::IndexTooWide(register.len()));
        }
        let mut value = 0u32;
        for (index, member) in register.iter().enumerate() {
            if self.member_word(*member)? & (1u64 << lane) != 0 {
                value |= 1u32 << index;
            }
        }
        Ok(value)
    }

    fn xor_value(
        &mut self,
        register: &[QubitOrBit],
        value: &ResolvedValue,
        lane: usize,
    ) -> Result<(), SimError> {
        for (index, member) in register.iter().enumerate() {
            if value.bit(index) {
                match member {
                    QubitOrBit::Qubit(qubit) => *self.qubit_mut(*qubit) ^= 1u64 << lane,
                    QubitOrBit::Bit(_) => return Err(SimError::LookupIntoClassical),
                }
            }
        }
        Ok(())
    }

    fn register_nonzero(&self, register: &[QubitOrBit], lane: usize) -> Result<bool, SimError> {
        for member in register {
            if self.member_word(*member)? & (1u64 << lane) != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn member_word(&self, member: QubitOrBit) -> Result<u64, SimError> {
        match member {
            QubitOrBit::Qubit(qubit) => self
                .qubits
                .get(qubit.0 as usize)
                .copied()
                .ok_or(SimError::UnknownQubit(qubit)),
            QubitOrBit::Bit(bit) => self
                .bits
                .get(bit.0 as usize)
                .copied()
                .ok_or(SimError::UnknownBit(bit)),
        }
    }

    pub fn set_register(&mut self, register: &[QubitOrBit], value: U256, lane: usize) {
        assert!(register.len() <= 256);
        for (index, member) in register.iter().enumerate() {
            let bit = value.bit(index);
            match member {
                QubitOrBit::Qubit(qubit) => set_lane(&mut self.qubits[qubit.0 as usize], lane, bit),
                QubitOrBit::Bit(classical) => {
                    set_lane(&mut self.bits[classical.0 as usize], lane, bit)
                }
            }
        }
    }

    pub fn get_register(&self, register: &[QubitOrBit], lane: usize) -> U256 {
        assert!(register.len() <= 256);
        let mut value = U256::ZERO;
        for (index, member) in register.iter().enumerate() {
            value.set_bit(
                index,
                self.member_word(*member).unwrap() & (1u64 << lane) != 0,
            );
        }
        value
    }
}

fn set_lane(word: &mut u64, lane: usize, value: bool) {
    if value {
        *word |= 1u64 << lane;
    } else {
        *word &= !(1u64 << lane);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SimError {
    #[error("condition stack underflow")]
    ConditionUnderflow,
    #[error("condition stack is unbalanced")]
    UnbalancedConditions,
    #[error("duplicate live lease l{}", .0.0)]
    DuplicateLease(LeaseId),
    #[error("unknown lease l{}", .0.0)]
    UnknownLease(LeaseId),
    #[error("dangling runtime leases: {0:?}")]
    DanglingLeases(Vec<LeaseId>),
    #[error("lease l{} executed on different lanes: expected {expected:#x}, got {actual:#x}", lease.0)]
    LeaseLaneMismatch {
        lease: LeaseId,
        expected: u64,
        actual: u64,
    },
    #[error("lease l{} index changed in lane {lane}: expected {expected}, got {actual}", lease.0)]
    IndexChanged {
        lease: LeaseId,
        lane: usize,
        expected: u32,
        actual: u32,
    },
    #[error("unknown register r{}", .0.0)]
    UnknownRegister(RegisterId),
    #[error("unknown qubit q{}", .0.0)]
    UnknownQubit(QubitId),
    #[error("unknown classical bit b{}", .0.0)]
    UnknownBit(BitId),
    #[error("lookup resolver is unavailable")]
    NoResolver,
    #[error("table resolution failed: {0}")]
    Table(String),
    #[error("lookup width mismatch: expected {expected}, got {actual}")]
    LookupWidth { expected: usize, actual: usize },
    #[error("lookup output register contains classical bits")]
    LookupIntoClassical,
    #[error("lookup index width {0} exceeds 32 bits")]
    IndexTooWide(usize),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{
        build_artifact, BuildError, CircuitBuilder, Track, WindowInstance, WindowRegisters,
    };
    use sha3::digest::ExtendableOutput;

    fn lookup_roundtrip(
        builder: &mut CircuitBuilder,
        instance: &WindowInstance<'_>,
        registers: &WindowRegisters<'_>,
    ) -> Result<(), BuildError> {
        let lease = builder.lookup(instance.base_table, registers.index)?;
        builder.unlookup(lease)
    }

    #[test]
    fn lookup_unlookup_zeroes_all_lanes() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "2");
        let artifact = build_artifact(Track::NeutralAtom, lookup_roundtrip).unwrap();
        let mut reader = sha3::Shake256::default().finalize_xof();
        let seeds = std::array::from_fn(|lane| [lane as u8 + 1; 32]);
        let mut simulator = Simulator::for_artifact(&artifact, seeds, &mut reader);
        let index = &artifact.registers[0].members;
        for lane in 0..64 {
            simulator.set_register(index, U256::from((lane % 4) as u64), lane);
        }
        simulator
            .try_apply_iter(artifact.operations.iter())
            .unwrap();
        assert_eq!(simulator.ancilla_failures, 0);
        assert_eq!(simulator.stats.forward_lookups, 64);
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }
}
