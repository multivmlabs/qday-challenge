#![allow(dead_code, unused_variables)]

pub use hardware_challenge_harness::{circuit, sim, weierstrass_elliptic_curve};
pub mod window_point_add;
pub use window_point_add as point_add;

fn main() {
    hardware_challenge_harness::build_circuit(
        hardware_challenge_harness::Track::Superconducting,
        window_point_add::build,
    )
    .unwrap();
}
