//! Participant-editable three-lookup TrailMix starter submission.

use alloy_primitives::U256;
use hardware_challenge_harness::circuit::{BitId, Op, OperationType, QubitId};
use hardware_challenge_harness::{
    BuildError, CircuitBuilder, TableExpr, WindowInstance, WindowRegisters,
};

pub type B = CircuitBuilder;
pub type OpSite = (&'static str, u32, u32);
pub const N: usize = 256;

mod arith;
mod trailmix_ludicrous;
mod venting;

pub const SECP256K1_P: U256 = U256::from_limbs([
    0xFFFFFFFEFFFFFC2F,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF,
]);

pub(crate) fn op_site_trace_enabled() -> bool {
    false
}
pub(crate) fn set_op_trace_context(_context: u32) -> u32 {
    0
}
pub(crate) fn restore_op_trace_context(_context: u32) {}
pub(crate) fn take_op_site_trace_for_constprop(_expected_len: usize) -> Option<Vec<OpSite>> {
    None
}
pub(crate) fn set_op_site_trace_from_constprop(_sites: Vec<OpSite>) {}

fn d1_phase_corrected_product_core_active() -> bool {
    false
}
fn direct_const_walks_enabled() -> bool {
    std::env::var("KAL_DIRECT_CONST_WALKS").ok().as_deref() == Some("1")
}
fn secp_direct_const_arith_enabled() -> bool {
    std::env::var("SECP_DIRECT_CONST_ARITH").ok().as_deref() == Some("1")
}
fn r84_lowq_enabled() -> bool {
    std::env::var("R84_LOWQ").ok().as_deref() == Some("1")
}
fn r84_lowq_cin_borrow_enabled() -> bool {
    std::env::var("R84_LOWQ_CIN_BORROW").ok().as_deref() == Some("1")
}
fn kal_vent_modadd_enabled() -> bool {
    std::env::var("KAL_VENT_MODADD").ok().as_deref() == Some("1")
}
fn kal_vent_halve_enabled() -> bool {
    std::env::var("KAL_VENT_HALVE").ok().as_deref() == Some("1")
}

pub(crate) fn emit_inverse<F: FnOnce(&mut B)>(builder: &mut B, body: F) {
    let start = builder.ops.len();
    body(builder);
    let forward: Vec<Op> = builder.ops.drain(start..).collect();
    for operation in forward.into_iter().rev() {
        match operation.kind {
            OperationType::X
            | OperationType::Z
            | OperationType::CX
            | OperationType::CZ
            | OperationType::CCX
            | OperationType::CCZ
            | OperationType::Swap => builder.push_op(operation),
            OperationType::R
            | OperationType::Register
            | OperationType::AppendToRegister
            | OperationType::DebugPrint => {}
            other => panic!("non-invertible {other:?} in arithmetic inverse block"),
        }
    }
}

pub fn build(
    builder: &mut CircuitBuilder,
    instance: &WindowInstance<'_>,
    registers: &WindowRegisters<'_>,
) -> Result<(), BuildError> {
    trailmix_ludicrous::prepare();
    let three_x = builder.derive_table(
        instance.base_table,
        TableExpr::field_mul_const(TableExpr::point_x(), U256::from(3)),
    )?;
    let active = compute_nonzero(builder, registers.index);
    let routed_x = builder.alloc_qubits(N);
    let routed_y = builder.alloc_qubits(N);
    for (&public, &working) in registers.target_x.iter().zip(&routed_x) {
        controlled_swap(builder, active, public, working);
    }
    for (&public, &working) in registers.target_y.iter().zip(&routed_y) {
        controlled_swap(builder, active, public, working);
    }
    let mut working_x = routed_x.clone();

    let first = builder.lookup(instance.base_table, registers.index)?;
    let first_point = first.output().to_vec();
    builder.quantum_controlled(active, |controlled| {
        trailmix_ludicrous::window::initial_subtract(
            controlled,
            &working_x,
            &routed_y,
            &first_point,
        );
        Ok(())
    })?;
    builder.unlookup(first)?;

    builder.quantum_controlled(active, |controlled| {
        trailmix_ludicrous::window::invert_slope(controlled, &mut working_x, &routed_y);
        Ok(())
    })?;
    // The in-place inverse may move the logical slope to freshly allocated
    // qubits and loan the original route destinations back to the allocator.
    // Reserve those zeroed destinations now so later lookups cannot reuse them.
    for &destination in &routed_x {
        if !working_x.contains(&destination) && !builder.is_qubit_live(destination) {
            builder.reacquire(destination);
        }
    }

    let middle = builder.lookup(three_x, registers.index)?;
    let selected_three_x = middle.output().to_vec();
    builder.quantum_controlled(active, |controlled| {
        trailmix_ludicrous::window::add_selected_three_x(controlled, &working_x, &selected_three_x);
        Ok(())
    })?;
    builder.unlookup(middle)?;

    builder.quantum_controlled(active, |controlled| {
        trailmix_ludicrous::window::square_and_multiply(controlled, &mut working_x, &routed_y);
        Ok(())
    })?;
    for &destination in &routed_x {
        if !working_x.contains(&destination) && !builder.is_qubit_live(destination) {
            builder.reacquire(destination);
        }
    }

    let last = builder.lookup(instance.base_table, registers.index)?;
    let last_point = last.output().to_vec();
    builder.quantum_controlled(active, |controlled| {
        trailmix_ludicrous::window::final_coordinates(
            controlled,
            &working_x,
            &routed_y,
            &last_point,
        );
        for (left, right) in route_swaps(&working_x, &routed_x) {
            controlled.swap(left, right);
        }
        Ok(())
    })?;
    builder.unlookup(last)?;

    for qubit in working_x
        .iter()
        .copied()
        .filter(|qubit| !routed_x.contains(qubit))
    {
        builder.free_zero(qubit);
    }
    for (&public, &working) in registers.target_x.iter().zip(&routed_x) {
        controlled_swap(builder, active, public, working);
    }
    for (&public, &working) in registers.target_y.iter().zip(&routed_y) {
        controlled_swap(builder, active, public, working);
    }
    for qubit in routed_x {
        builder.free_zero(qubit);
    }
    for qubit in routed_y {
        builder.free_zero(qubit);
    }

    uncompute_nonzero(builder, registers.index, active);
    builder.free_zero(active);
    Ok(())
}

fn controlled_swap(builder: &mut B, control: QubitId, left: QubitId, right: QubitId) {
    builder.cx(right, left);
    builder.ccx(control, left, right);
    builder.cx(right, left);
}

fn compute_nonzero(builder: &mut B, index: &[QubitId]) -> QubitId {
    assert!(!index.is_empty());
    let result = builder.alloc_qubit();
    builder.x(result);
    for &qubit in index {
        builder.x(qubit);
    }
    toggle_all_ones(builder, index, result);
    for &qubit in index {
        builder.x(qubit);
    }
    result
}

fn uncompute_nonzero(builder: &mut B, index: &[QubitId], result: QubitId) {
    for &qubit in index {
        builder.x(qubit);
    }
    toggle_all_ones(builder, index, result);
    for &qubit in index {
        builder.x(qubit);
    }
    builder.x(result);
}

fn toggle_all_ones(builder: &mut B, controls: &[QubitId], target: QubitId) {
    if controls.len() == 1 {
        builder.cx(controls[0], target);
        return;
    }
    let chain = builder.alloc_qubits(controls.len() - 1);
    builder.ccx(controls[0], controls[1], chain[0]);
    for index in 2..controls.len() {
        builder.ccx(chain[index - 2], controls[index], chain[index - 1]);
    }
    builder.cx(*chain.last().unwrap(), target);
    for index in (2..controls.len()).rev() {
        builder.ccx(chain[index - 2], controls[index], chain[index - 1]);
    }
    builder.ccx(controls[0], controls[1], chain[0]);
    for qubit in chain {
        builder.free_zero(qubit);
    }
}

fn route_swaps(source: &[QubitId], destination: &[QubitId]) -> Vec<(QubitId, QubitId)> {
    use std::collections::HashMap;
    let mut locations = source.to_vec();
    let mut positions: HashMap<u64, usize> =
        source.iter().enumerate().map(|(i, q)| (q.0, i)).collect();
    let mut swaps = Vec::new();
    for (index, target) in destination.iter().copied().enumerate() {
        let current = locations[index];
        if current == target {
            continue;
        }
        swaps.push((target, current));
        let displaced = positions.get(&target.0).copied();
        positions.insert(target.0, index);
        locations[index] = target;
        if let Some(other) = displaced {
            positions.insert(current.0, other);
            locations[other] = current;
        } else {
            positions.remove(&current.0);
        }
    }
    swaps
}
