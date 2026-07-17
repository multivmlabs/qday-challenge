//! Frozen infrastructure for the hardware-weighted windowed point-addition challenge.
//!
//! Track crates provide only a `window_point_add::build` function. This crate owns
//! artifact construction, validation, hidden table bindings, simulation, and scoring.

pub mod artifact;
pub mod builder;
pub mod circuit;
pub mod evaluator;
pub mod lease;
pub mod profiles;
pub mod score;
pub mod sim;
pub mod table;
pub mod table_binding;
pub mod verify;
pub mod weierstrass_elliptic_curve;

pub use artifact::{Artifact, ArtifactError};
pub use builder::{
    build_circuit, BuildError, BuildFn, CircuitBuilder, CurveParameters, Track, WindowInstance,
    WindowRegisters,
};
pub use circuit::{BitId, QubitId, RegisterId};
pub use table::{AffinePointEntry, OpaqueTableHandle, TableEntryType, TableExpr, TableSchema};

pub const CHALLENGE_NAME: &str = "secp256k1-windowed-point-addition";
pub const CHALLENGE_VERSION: &str = "1.0";
pub const OFFICIAL_WINDOW_BITS: usize = 16;
pub const OFFICIAL_TABLE_ENTRIES: usize = 1 << OFFICIAL_WINDOW_BITS;
pub const OFFICIAL_SHOTS: u64 = 1 << 20;
pub const MAX_EXECUTION_OPS: usize = 250_000_000;
pub const MAX_LIVE_QUBITS: usize = 16_384;
pub const MAX_CLASSICAL_BITS: usize = 1 << 20;
pub const MAX_CONDITION_DEPTH: usize = 1_024;

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
