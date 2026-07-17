use super::arith::{mod_add_exact, mod_neg, mod_sub_vented};
use super::gcd::{mod_mul_inverse_in_place, Direction};
use super::square::mod_square_sub_pm_secp256k1_symmetric;
use super::B;
use crate::circuit::QubitId;

const N: usize = 256;

pub fn initial_subtract(
    circuit: &mut B,
    target_x: &[QubitId],
    target_y: &[QubitId],
    point: &[QubitId],
) {
    assert_eq!(point.len(), 2 * N);
    circuit.set_phase("window_initial_x_subtract");
    mod_sub_vented(circuit, &point[..N], target_x);
    circuit.set_phase("window_initial_y_subtract");
    mod_sub_vented(circuit, &point[N..], target_y);
}

pub fn invert_slope(circuit: &mut B, target_x: &mut Vec<QubitId>, target_y: &[QubitId]) {
    circuit.set_phase("window_inverse");
    *target_x = mod_mul_inverse_in_place(
        circuit,
        std::mem::take(target_x),
        target_y,
        Direction::Inverse,
    );
}

pub fn add_selected_three_x(circuit: &mut B, slope: &[QubitId], selected_three_x: &[QubitId]) {
    assert_eq!(selected_three_x.len(), N);
    circuit.set_phase("window_add_three_x");
    mod_add_exact(circuit, selected_three_x, slope);
}

pub fn square_and_multiply(circuit: &mut B, target_x: &mut Vec<QubitId>, target_y: &[QubitId]) {
    circuit.set_phase("window_square");
    mod_square_sub_pm_secp256k1_symmetric(circuit, target_y, target_x);
    circuit.set_phase("window_forward_multiply");
    *target_x = mod_mul_inverse_in_place(
        circuit,
        std::mem::take(target_x),
        target_y,
        Direction::Forward,
    );
}

pub fn final_coordinates(
    circuit: &mut B,
    target_x: &[QubitId],
    target_y: &[QubitId],
    point: &[QubitId],
) {
    assert_eq!(point.len(), 2 * N);
    circuit.set_phase("window_final_y_subtract");
    mod_sub_vented(circuit, &point[N..], target_y);
    circuit.set_phase("window_final_x_reverse_subtract");
    mod_sub_vented(circuit, &point[..N], target_x);
    mod_neg(circuit, target_x);
}
