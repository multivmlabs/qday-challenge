//! Trusted structural validation and sampled failure classification helpers.

use crate::artifact::Artifact;
use crate::builder::{compute_instance_id, RegisterKind, RegisterRole};
use crate::circuit::{
    analyze_ops, BitId, LeaseId, OperationType, QubitId, QubitOrBit, RegisterId, NO_BIT, NO_QUBIT,
    NO_REG, NO_TABLE,
};
use crate::lease::{LeaseBook, LookupMeta};
use crate::table::TableEntryType;
use crate::{
    CHALLENGE_NAME, CHALLENGE_VERSION, MAX_CLASSICAL_BITS, MAX_CONDITION_DEPTH, MAX_EXECUTION_OPS,
    MAX_LIVE_QUBITS,
};
use std::collections::{BTreeMap, BTreeSet};

pub fn validate_artifact(artifact: &Artifact) -> Result<(), ValidationError> {
    if artifact.format_version != 1 {
        return Err(ValidationError::FormatVersion(artifact.format_version));
    }
    if artifact.challenge != CHALLENGE_NAME || artifact.challenge_version != CHALLENGE_VERSION {
        return Err(ValidationError::ChallengeIdentity);
    }
    artifact
        .table_schema
        .validate()
        .map_err(|error| ValidationError::Table(error.to_string()))?;
    if artifact.curve != crate::builder::CurveParameters::secp256k1()
        || artifact.table_schema.entry_qubits != 512
        || artifact.table_schema.entry_type != TableEntryType::Affine
    {
        return Err(ValidationError::ChallengeParameters);
    }
    if artifact.instance_id != compute_instance_id(&artifact.curve, &artifact.table_schema) {
        return Err(ValidationError::InstanceDigest);
    }
    if artifact.operations.len() > MAX_EXECUTION_OPS {
        return Err(ValidationError::OperationLimit(artifact.operations.len()));
    }
    if artifact.peak_qubits > MAX_LIVE_QUBITS {
        return Err(ValidationError::QubitLimit(artifact.peak_qubits));
    }
    validate_registers(artifact)?;
    validate_tables(artifact)?;
    let lifetimes = validate_lifetimes(artifact)?;
    validate_operations_and_leases(artifact, &lifetimes)?;
    Ok(())
}

fn validate_registers(artifact: &Artifact) -> Result<(), ValidationError> {
    for (index, register) in artifact.registers.iter().enumerate() {
        if register.id.0 as usize != index {
            return Err(ValidationError::RegisterIds);
        }
        for member in &register.members {
            let matches = matches!(
                (register.kind, member),
                (RegisterKind::Qubit, QubitOrBit::Qubit(_))
                    | (RegisterKind::Bit, QubitOrBit::Bit(_))
            );
            if !matches {
                return Err(ValidationError::RegisterKind(register.id));
            }
        }
    }
    let public: Vec<_> = artifact.public_registers().collect();
    if public.len() != 3 {
        return Err(ValidationError::PublicShape(
            "expected exactly three public registers".into(),
        ));
    }
    for (register, name, width) in [
        (public[0], "index", artifact.table_schema.window_bits),
        (public[1], "target_x", 256),
        (public[2], "target_y", 256),
    ] {
        if register.name != name
            || register.kind != RegisterKind::Qubit
            || register.role != RegisterRole::PublicInputOutput
            || register.members.len() != width
        {
            return Err(ValidationError::PublicShape(format!(
                "register {} must be a {width}-qubit input/output named {name}",
                register.id.0,
            )));
        }
    }
    if public[0].id != RegisterId(0)
        || public[1].id != RegisterId(1)
        || public[2].id != RegisterId(2)
    {
        return Err(ValidationError::PublicShape(
            "public registers must be first and ordered".into(),
        ));
    }
    let (_, _, _, analyzed) = analyze_ops(artifact.operations.iter());
    if analyzed.len() != artifact.registers.len() {
        return Err(ValidationError::RegisterMetadata);
    }
    for register in &artifact.registers {
        if analyzed[register.id.0 as usize] != register.members {
            return Err(ValidationError::RegisterMetadata);
        }
    }
    Ok(())
}

fn validate_tables(artifact: &Artifact) -> Result<(), ValidationError> {
    if artifact.tables.is_empty() {
        return Err(ValidationError::MissingBaseTable);
    }
    for (index, table) in artifact.tables.iter().enumerate() {
        if table.id.0 as usize != index {
            return Err(ValidationError::TableIds);
        }
        table
            .schema
            .validate()
            .map_err(|error| ValidationError::Table(error.to_string()))?;
        if table.schema.window_bits != artifact.table_schema.window_bits
            || table.schema.entries != artifact.table_schema.entries
        {
            return Err(ValidationError::Table(
                "view cardinality differs from the base table".into(),
            ));
        }
        match (index, table.base, table.expr.as_ref()) {
            (0, None, None) if table.schema == artifact.table_schema => {}
            (0, _, _) => return Err(ValidationError::MissingBaseTable),
            (_, Some(base), Some(expression)) => {
                if base != crate::circuit::TableId(0) || base.0 as usize >= index {
                    return Err(ValidationError::Table(
                        "derived views must reference the affine base table".into(),
                    ));
                }
                let width = expression
                    .output_qubits()
                    .map_err(|error| ValidationError::Table(error.to_string()))?;
                if width != table.schema.entry_qubits {
                    return Err(ValidationError::Table(
                        "derived expression width mismatch".into(),
                    ));
                }
            }
            _ => {
                return Err(ValidationError::Table(
                    "malformed derived table declaration".into(),
                ))
            }
        }
    }
    Ok(())
}

type LifetimeIndex = BTreeMap<QubitId, Vec<(usize, Option<usize>)>>;

fn validate_lifetimes(artifact: &Artifact) -> Result<LifetimeIndex, ValidationError> {
    let operation_count = artifact.operations.len();
    let mut by_qubit: BTreeMap<QubitId, Vec<(usize, Option<usize>)>> = BTreeMap::new();
    let mut events: BTreeMap<usize, isize> = BTreeMap::new();
    for lifetime in &artifact.qubit_lifetimes {
        if lifetime.allocated_at > operation_count
            || lifetime
                .released_at
                .is_some_and(|end| end > operation_count || end < lifetime.allocated_at)
        {
            return Err(ValidationError::Lifetime(lifetime.qubit));
        }
        by_qubit
            .entry(lifetime.qubit)
            .or_default()
            .push((lifetime.allocated_at, lifetime.released_at));
        *events.entry(lifetime.allocated_at).or_default() += 1;
        if let Some(end) = lifetime.released_at {
            *events.entry(end).or_default() -= 1;
        }
    }
    for (qubit, intervals) in &mut by_qubit {
        intervals.sort_by_key(|interval| interval.0);
        for pair in intervals.windows(2) {
            if pair[0].1.unwrap_or(usize::MAX) > pair[1].0 {
                return Err(ValidationError::Lifetime(*qubit));
            }
        }
    }
    for qubit in artifact.public_registers().flat_map(|register| {
        register.members.iter().filter_map(|member| match member {
            QubitOrBit::Qubit(qubit) => Some(*qubit),
            QubitOrBit::Bit(_) => None,
        })
    }) {
        let valid = by_qubit
            .get(&qubit)
            .is_some_and(|intervals| intervals.len() == 1 && intervals[0].1.is_none());
        if !valid {
            return Err(ValidationError::PublicLifetime(qubit));
        }
    }
    let mut live = 0isize;
    let mut peak = 0isize;
    for delta in events.values() {
        live += delta;
        peak = peak.max(live);
    }
    if live < 0 || peak as usize != artifact.peak_qubits {
        return Err(ValidationError::PeakMismatch {
            declared: artifact.peak_qubits,
            recomputed: peak.max(0) as usize,
        });
    }
    Ok(by_qubit)
}

fn validate_operations_and_leases(
    artifact: &Artifact,
    lifetimes: &LifetimeIndex,
) -> Result<(), ValidationError> {
    let max_bit = artifact
        .operations
        .iter()
        .flat_map(|operation| [operation.c_target, operation.c_condition])
        .filter(|bit| *bit != NO_BIT)
        .map(|bit| bit.0)
        .max();
    if max_bit.is_some_and(|bit| bit as usize >= MAX_CLASSICAL_BITS) {
        return Err(ValidationError::ClassicalBitLimit(
            max_bit.unwrap() as usize + 1,
        ));
    }
    let mut condition_stack: Vec<BitId> = Vec::new();
    let mut leases = LeaseBook::default();
    let mut lookup_positions = BTreeMap::new();
    let declarations: BTreeMap<LeaseId, &LookupMeta> = artifact
        .leases
        .iter()
        .map(|meta| (meta.lease, meta))
        .collect();
    if declarations.len() != artifact.leases.len() {
        return Err(ValidationError::Lease("duplicate lease declaration".into()));
    }
    let mut observed = BTreeSet::new();
    for (index, operation) in artifact.operations.iter().enumerate() {
        operation
            .validate_result()
            .map_err(|error| ValidationError::Operation(index, error))?;
        for qubit in [
            operation.q_control2,
            operation.q_control1,
            operation.q_target,
        ] {
            if qubit == NO_QUBIT {
                continue;
            }
            if !qubit_live(lifetimes, qubit, index) {
                return Err(ValidationError::QubitUse {
                    operation: index,
                    qubit,
                });
            }
        }
        for register in [operation.r_target, operation.r_target2] {
            if register != NO_REG && register.0 as usize >= artifact.registers.len() {
                return Err(ValidationError::RegisterUse {
                    operation: index,
                    register,
                });
            }
        }
        if operation.table != NO_TABLE && operation.table.0 as usize >= artifact.tables.len() {
            return Err(ValidationError::Operation(
                index,
                "table id is out of range".into(),
            ));
        }
        match operation.kind {
            OperationType::PushCondition => {
                condition_stack.push(operation.c_condition);
                if condition_stack.len() > MAX_CONDITION_DEPTH {
                    return Err(ValidationError::ConditionDepth(condition_stack.len()));
                }
            }
            OperationType::PopCondition => {
                condition_stack
                    .pop()
                    .ok_or(ValidationError::ConditionUnderflow(index))?;
            }
            OperationType::Lookup => {
                let declaration = declarations.get(&operation.lease).ok_or_else(|| {
                    ValidationError::Lease(format!("l{} has no declaration", operation.lease.0))
                })?;
                let expected = LookupMeta {
                    lease: operation.lease,
                    table: operation.table,
                    index_register: operation.r_target,
                    output_register: operation.r_target2,
                    condition: operation.c_condition,
                    condition_stack: condition_stack.clone(),
                };
                if **declaration != expected {
                    return Err(ValidationError::Lease(format!(
                        "l{} metadata mismatch",
                        operation.lease.0
                    )));
                }
                validate_lookup_registers(artifact, &expected)?;
                leases
                    .open(expected)
                    .map_err(|error| ValidationError::Lease(error.to_string()))?;
                lookup_positions.insert(operation.lease, index);
                observed.insert(operation.lease);
            }
            OperationType::Unlookup => {
                let declaration = declarations.get(&operation.lease).ok_or_else(|| {
                    ValidationError::Lease(format!("l{} has no declaration", operation.lease.0))
                })?;
                let lookup_position =
                    lookup_positions
                        .get(&operation.lease)
                        .copied()
                        .ok_or_else(|| {
                            ValidationError::Lease(format!("l{} was not opened", operation.lease.0))
                        })?;
                validate_lookup_release(artifact, declaration, lookup_position, index)?;
                leases
                    .consume(operation.lease, operation.c_condition, &condition_stack)
                    .map_err(|error| ValidationError::Lease(error.to_string()))?;
            }
            _ => {}
        }
    }
    if !condition_stack.is_empty() {
        return Err(ValidationError::UnbalancedConditions);
    }
    leases
        .finish()
        .map_err(|error| ValidationError::Lease(error.to_string()))?;
    if observed.len() != artifact.leases.len() {
        return Err(ValidationError::Lease("unused lease declaration".into()));
    }
    Ok(())
}

fn validate_lookup_registers(
    artifact: &Artifact,
    meta: &LookupMeta,
) -> Result<(), ValidationError> {
    let table = &artifact.tables[meta.table.0 as usize];
    let index = &artifact.registers[meta.index_register.0 as usize];
    let output = &artifact.registers[meta.output_register.0 as usize];
    if index.kind != RegisterKind::Qubit || index.members.len() != table.schema.window_bits {
        return Err(ValidationError::Lease(
            "lookup index register has the wrong shape".into(),
        ));
    }
    if output.kind != RegisterKind::Qubit
        || output.role != RegisterRole::LookupOutput
        || output.members.len() != table.schema.entry_qubits
    {
        return Err(ValidationError::Lease(
            "lookup output register has the wrong shape".into(),
        ));
    }
    let unique: BTreeSet<_> = output
        .members
        .iter()
        .filter_map(|member| match member {
            QubitOrBit::Qubit(qubit) => Some(*qubit),
            QubitOrBit::Bit(_) => None,
        })
        .collect();
    if unique.len() != output.members.len() {
        return Err(ValidationError::Lease(
            "lookup output register aliases one of its own qubits".into(),
        ));
    }
    Ok(())
}

fn validate_lookup_release(
    artifact: &Artifact,
    meta: &LookupMeta,
    lookup_position: usize,
    unlookup_position: usize,
) -> Result<(), ValidationError> {
    let output = &artifact.registers[meta.output_register.0 as usize];
    for member in &output.members {
        let QubitOrBit::Qubit(qubit) = member else {
            unreachable!()
        };
        let valid = artifact.qubit_lifetimes.iter().any(|lifetime| {
            lifetime.qubit == *qubit
                && lifetime.allocated_at <= lookup_position
                && lifetime.released_at == Some(unlookup_position + 1)
        });
        if !valid {
            return Err(ValidationError::Lease(format!(
                "l{} does not release q{} at its UNLOOKUP boundary",
                meta.lease.0, qubit.0,
            )));
        }
    }
    Ok(())
}

fn qubit_live(lifetimes: &LifetimeIndex, qubit: QubitId, operation: usize) -> bool {
    let Some(intervals) = lifetimes.get(&qubit) else {
        return false;
    };
    let insertion = intervals.partition_point(|(allocated_at, _)| *allocated_at <= operation);
    insertion != 0 && intervals[insertion - 1].1.is_none_or(|end| operation < end)
}

#[derive(Debug, thiserror::Error)]
pub enum ValidationError {
    #[error("unsupported artifact format version {0}")]
    FormatVersion(u32),
    #[error("challenge name/version mismatch")]
    ChallengeIdentity,
    #[error("curve or base-table schema differs from the fixed challenge parameters")]
    ChallengeParameters,
    #[error("curve/schema instance digest mismatch")]
    InstanceDigest,
    #[error("artifact contains {0} operations, exceeding the limit")]
    OperationLimit(usize),
    #[error("artifact declares {0} peak qubits, exceeding the limit")]
    QubitLimit(usize),
    #[error("artifact uses {0} classical bits, exceeding the limit")]
    ClassicalBitLimit(usize),
    #[error("register identifiers are not canonical")]
    RegisterIds,
    #[error("register r{} has members of the wrong type", .0.0)]
    RegisterKind(RegisterId),
    #[error("public register shape is invalid: {0}")]
    PublicShape(String),
    #[error("register metadata does not match the operation stream")]
    RegisterMetadata,
    #[error("base table declaration is absent or invalid")]
    MissingBaseTable,
    #[error("table identifiers are not canonical")]
    TableIds,
    #[error("table declaration is invalid: {0}")]
    Table(String),
    #[error("qubit q{} has an invalid or overlapping lifetime", .0.0)]
    Lifetime(QubitId),
    #[error("public input/output q{} does not remain live for the entire circuit", .0.0)]
    PublicLifetime(QubitId),
    #[error("peak qubit mismatch: declared {declared}, recomputed {recomputed}")]
    PeakMismatch { declared: usize, recomputed: usize },
    #[error("operation {0} is invalid: {1}")]
    Operation(usize, String),
    #[error("operation {operation} uses q{} outside its lifetime", qubit.0)]
    QubitUse { operation: usize, qubit: QubitId },
    #[error("operation {operation} uses unknown register r{}", register.0)]
    RegisterUse {
        operation: usize,
        register: RegisterId,
    },
    #[error("condition stack underflow at operation {0}")]
    ConditionUnderflow(usize),
    #[error("condition depth {0} exceeds the limit")]
    ConditionDepth(usize),
    #[error("condition stack is unbalanced")]
    UnbalancedConditions,
    #[error("lookup lease validation failed: {0}")]
    Lease(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{
        build_artifact, BuildError, CircuitBuilder, Track, WindowInstance, WindowRegisters,
    };

    fn empty(
        _builder: &mut CircuitBuilder,
        _instance: &WindowInstance<'_>,
        _registers: &WindowRegisters<'_>,
    ) -> Result<(), BuildError> {
        Ok(())
    }

    #[test]
    fn fixed_shape_validates_and_mutation_fails() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let mut artifact = build_artifact(Track::NeutralAtom, empty).unwrap();
        validate_artifact(&artifact).unwrap();
        artifact.registers[0].name = "wrong".into();
        assert!(matches!(
            validate_artifact(&artifact),
            Err(ValidationError::PublicShape(_))
        ));
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }

    fn one_lookup(
        builder: &mut CircuitBuilder,
        instance: &WindowInstance<'_>,
        registers: &WindowRegisters<'_>,
    ) -> Result<(), BuildError> {
        let lease = builder.lookup(instance.base_table, registers.index)?;
        builder.unlookup(lease)
    }

    #[test]
    fn broken_lease_is_rejected() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let mut artifact = build_artifact(Track::NeutralAtom, one_lookup).unwrap();
        let unlookup = artifact
            .operations
            .iter_mut()
            .find(|operation| operation.kind == OperationType::Unlookup)
            .unwrap();
        unlookup.lease = LeaseId(999);
        assert!(matches!(
            validate_artifact(&artifact),
            Err(ValidationError::Lease(_))
        ));
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }

    #[test]
    fn public_register_must_remain_live() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let mut artifact = build_artifact(Track::NeutralAtom, empty).unwrap();
        let public = match artifact.registers[1].members[0] {
            QubitOrBit::Qubit(qubit) => qubit,
            QubitOrBit::Bit(_) => unreachable!(),
        };
        artifact
            .qubit_lifetimes
            .iter_mut()
            .find(|lifetime| lifetime.qubit == public)
            .unwrap()
            .released_at = Some(artifact.operations.len());
        assert!(matches!(
            validate_artifact(&artifact),
            Err(ValidationError::PublicLifetime(qubit)) if qubit == public
        ));
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }
}
