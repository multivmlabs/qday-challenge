//! Authoritative build-independent evaluation pipeline.

use crate::artifact::Artifact;
use crate::builder::Track;
use crate::circuit::{OperationType, QubitOrBit};
use crate::profiles::HardwareProfile;
use crate::score::{
    calculate_score, ExecutionTotals, FailureCounts, ResultRecord, LOOKUP_CCX_EQUIVALENTS,
    MAX_ERROR_DENOMINATOR, MAX_ERROR_NUMERATOR,
};
use crate::sim::{SimError, Simulator};
use crate::table_binding::{TableResolver, TableSeed};
use crate::verify::validate_artifact;
use crate::{CHALLENGE_NAME, CHALLENGE_VERSION, OFFICIAL_SHOTS};
use alloy_primitives::U256;
use sha2::Digest;
use sha3::digest::{ExtendableOutput, Update, XofReader};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct EvaluationOptions {
    pub track: Track,
    pub shots: u64,
    pub replay_seed: Option<[u8; 32]>,
}

impl EvaluationOptions {
    pub fn official(track: Track) -> Self {
        Self {
            track,
            shots: OFFICIAL_SHOTS,
            replay_seed: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EvaluationOutcome {
    pub accepted: bool,
    pub record: ResultRecord,
}

#[derive(Clone, Copy)]
struct ShotCase {
    table_seed: TableSeed,
    index: u32,
    input: (U256, U256),
    expected: (U256, U256),
}

pub fn evaluate_artifact(
    artifact: &Artifact,
    options: &EvaluationOptions,
) -> Result<EvaluationOutcome, EvaluationError> {
    validate_artifact(artifact)?;
    if artifact.track != options.track {
        return Err(EvaluationError::TrackMismatch {
            artifact: artifact.track,
            requested: options.track,
        });
    }
    if options.shots == OFFICIAL_SHOTS
        && artifact.table_schema.window_bits != crate::OFFICIAL_WINDOW_BITS
    {
        return Err(EvaluationError::OfficialWindow(
            artifact.table_schema.window_bits,
        ));
    }
    if options.shots == 0 || !options.shots.is_multiple_of(64) {
        return Err(EvaluationError::ShotCount(options.shots));
    }
    let identity = artifact.identity_sha256()?;
    let artifact_hash = artifact.sample_hash_shake256()?;
    let (sample_seed, sample_seed_source) = match options.replay_seed {
        Some(seed) => (seed, "trusted-replay-seed".to_string()),
        None => {
            let mut random = [0u8; 32];
            getrandom::fill(&mut random)
                .map_err(|error| EvaluationError::Random(error.to_string()))?;
            (
                derive_sample_seed(random, artifact_hash),
                "trusted-os-random-plus-artifact-hash".to_string(),
            )
        }
    };

    let profile = HardwareProfile::for_track(options.track)?;
    let mut totals = ExecutionTotals::new(options.shots);
    let mut failures = FailureCounts::default();
    let public_qubits: BTreeSet<_> = artifact
        .public_registers()
        .flat_map(|register| register.members.iter())
        .filter_map(|member| {
            if let QubitOrBit::Qubit(qubit) = member {
                Some(*qubit)
            } else {
                None
            }
        })
        .collect();
    let mut oracle_resolver = TableResolver::new(artifact.curve, &artifact.tables);
    let index_register = artifact.registers[0].members.clone();
    let x_register = artifact.registers[1].members.clone();
    let y_register = artifact.registers[2].members.clone();

    for batch in 0..(options.shots / 64) {
        let mut cases = [ShotCase {
            table_seed: [0; 32],
            index: 0,
            input: (U256::ZERO, U256::ZERO),
            expected: (U256::ZERO, U256::ZERO),
        }; 64];
        for (lane, case) in cases.iter_mut().enumerate() {
            let shot = batch * 64 + lane as u64;
            *case = sample_case(
                sample_seed,
                artifact_hash,
                shot,
                artifact,
                &mut oracle_resolver,
            )?;
        }
        let table_seeds = std::array::from_fn(|lane| cases[lane].table_seed);
        let mut measurement_reader =
            domain_xof(sample_seed, artifact_hash, b"measurement-batch", batch);
        let mut simulator = Simulator::for_artifact(artifact, table_seeds, &mut measurement_reader);
        for (lane, case) in cases.iter().enumerate() {
            simulator.set_register(&index_register, U256::from(case.index), lane);
            simulator.set_register(&x_register, case.input.0, lane);
            simulator.set_register(&y_register, case.input.1, lane);
        }
        simulator.try_apply_iter(artifact.operations.iter())?;

        let mut classical_mask = 0u64;
        for (lane, case) in cases.iter().enumerate() {
            let output_index = simulator.get_register(&index_register, lane);
            let output_x = simulator.get_register(&x_register, lane);
            let output_y = simulator.get_register(&y_register, lane);
            let canonical = output_x < artifact.curve.modulus && output_y < artifact.curve.modulus;
            if output_index != U256::from(case.index)
                || !canonical
                || output_x != case.expected.0
                || output_y != case.expected.1
            {
                classical_mask |= 1u64 << lane;
            }
        }
        let phase_mask = simulator.phase;
        let mut ancilla_mask = simulator.ancilla_failures;
        for (id, word) in simulator.qubits.iter().enumerate() {
            if !public_qubits.contains(&crate::circuit::QubitId(id as u64)) {
                ancilla_mask |= *word;
            }
        }
        failures.classical += classical_mask.count_ones() as u64;
        failures.phase += phase_mask.count_ones() as u64;
        failures.ancilla += ancilla_mask.count_ones() as u64;
        failures.union += (classical_mask | phase_mask | ancilla_mask).count_ones() as u64;
        for value in 0..OperationType::COUNT {
            totals.ordinary[value] += simulator.stats.ordinary[value] as u128;
        }
        totals.forward_lookups += simulator.stats.forward_lookups as u128;
    }

    let exact = calculate_score(&profile, artifact.peak_qubits, &totals, failures)?;
    let mut averages = BTreeMap::new();
    for kind in [
        OperationType::Neg,
        OperationType::X,
        OperationType::Z,
        OperationType::CX,
        OperationType::CZ,
        OperationType::Swap,
        OperationType::R,
        OperationType::Hmr,
        OperationType::CCX,
        OperationType::CCZ,
    ] {
        averages.insert(
            kind.name().to_string(),
            totals.count(kind) as f64 / options.shots as f64,
        );
    }
    let successful = options.shots - failures.union;
    let mut record = ResultRecord {
        challenge: CHALLENGE_NAME.into(),
        challenge_version: CHALLENGE_VERSION.into(),
        profile: profile.id.clone(),
        window_bits: artifact.table_schema.window_bits,
        logical_table_entries: artifact.table_schema.entries,
        table_bindings: options.shots,
        shots: options.shots,
        max_sampled_error_rate: MAX_ERROR_NUMERATOR as f64 / MAX_ERROR_DENOMINATOR as f64,
        max_failed_shots: FailureCounts::max_accepted(options.shots),
        peak_qubits: artifact.peak_qubits,
        successful_shots: successful,
        failed_shots: failures.union,
        classical_failure_shots: failures.classical,
        phase_failure_shots: failures.phase,
        ancilla_failure_shots: failures.ancilla,
        p_succ: exact.success_probability.to_f64(),
        average_forward_lookups: totals.forward_lookups as f64 / options.shots as f64,
        average_lookup_ccx_equivalents: totals.forward_lookups as f64
            * LOOKUP_CCX_EQUIVALENTS as f64
            / options.shots as f64,
        average_weighted_work_units: exact.mean_weighted_work.to_f64(),
        score: exact.score.to_f64(),
        average_executed_ordinary_operator_counts: averages,
        artifact_identity_sha256: hex::encode(identity),
        artifact_sample_shake256_256: hex::encode(artifact_hash),
        sample_seed: hex::encode(sample_seed),
        sample_seed_source,
        weights_version: profile.id,
        record_signature_sha256: String::new(),
    };
    record.record_signature_sha256 = sign_record(&record)?;
    Ok(EvaluationOutcome {
        accepted: failures.accepted(options.shots),
        record,
    })
}

fn sample_case(
    sample_seed: [u8; 32],
    artifact_hash: [u8; 32],
    shot: u64,
    artifact: &Artifact,
    resolver: &mut TableResolver,
) -> Result<ShotCase, EvaluationError> {
    let mut reader = domain_xof(sample_seed, artifact_hash, b"shot", shot);
    let mut table_seed = [0u8; 32];
    reader.read(&mut table_seed);
    let index = if artifact.table_schema.window_bits < crate::OFFICIAL_WINDOW_BITS {
        // Development artifacts exhaust their small index domain repeatedly.
        // Each shot still receives an independent hidden table binding.
        (shot as usize % artifact.table_schema.entries) as u32
    } else if shot.is_multiple_of(4096) {
        0
    } else {
        let mut bytes = [0u8; 4];
        reader.read(&mut bytes);
        u32::from_le_bytes(bytes) & ((1u32 << artifact.table_schema.window_bits) - 1)
    };
    let selected = resolver.resolve_base_point(table_seed, index);
    loop {
        let mut scalar_bytes = [0u8; 32];
        reader.read(&mut scalar_bytes);
        let scalar = U256::from_le_bytes(scalar_bytes);
        let input = resolver.curve().mul(
            artifact.curve.generator_x,
            artifact.curve.generator_y,
            scalar,
        );
        if input == (U256::ZERO, U256::ZERO) {
            continue;
        }
        if index != 0 && selected.is_some_and(|point| point.0 == input.0) {
            continue;
        }
        let expected = match selected {
            None => input,
            Some(point) => resolver.curve().add(input.0, input.1, point.0, point.1),
        };
        return Ok(ShotCase {
            table_seed,
            index,
            input,
            expected,
        });
    }
}

pub fn derive_sample_seed(random: [u8; 32], artifact_hash: [u8; 32]) -> [u8; 32] {
    let mut hasher = sha3::Shake256::default();
    hasher.update(&random);
    hasher.update(&artifact_hash);
    let mut output = [0u8; 32];
    hasher.finalize_xof().read(&mut output);
    output
}

fn domain_xof(
    sample_seed: [u8; 32],
    artifact_hash: [u8; 32],
    domain: &[u8],
    index: u64,
) -> sha3::Shake256Reader {
    let mut hasher = sha3::Shake256::default();
    hasher.update(b"hardware-challenge-stream-v1\0");
    hasher.update(&(domain.len() as u64).to_le_bytes());
    hasher.update(domain);
    hasher.update(&index.to_le_bytes());
    hasher.update(&sample_seed);
    hasher.update(&artifact_hash);
    hasher.finalize_xof()
}

fn sign_record(record: &ResultRecord) -> Result<String, EvaluationError> {
    // Local harness attestation. Production wraps the same canonical record in
    // the platform's signing service; no private signing key is shipped here.
    let bytes = serde_json::to_vec(record)?;
    let mut hasher = sha2::Sha256::new();
    sha2::Digest::update(&mut hasher, b"hardware-challenge-local-record-v1\0");
    sha2::Digest::update(&mut hasher, bytes);
    Ok(hex::encode(hasher.finalize()))
}

pub fn write_result(path: &Path, record: &ResultRecord) -> Result<(), EvaluationError> {
    let bytes = serde_json::to_vec_pretty(record)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum EvaluationError {
    #[error(transparent)]
    Artifact(#[from] crate::artifact::ArtifactError),
    #[error(transparent)]
    Validation(#[from] crate::verify::ValidationError),
    #[error(transparent)]
    Profile(#[from] crate::profiles::ProfileError),
    #[error(transparent)]
    Score(#[from] crate::score::ScoreError),
    #[error(transparent)]
    Simulation(#[from] SimError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("artifact is bound to {artifact}, but evaluation requested {requested}")]
    TrackMismatch { artifact: Track, requested: Track },
    #[error("shot count must be a nonzero multiple of 64, got {0}")]
    ShotCount(u64),
    #[error("an official-size run requires a 16-bit artifact, got w={0}")]
    OfficialWindow(usize),
    #[error("trusted random source failed: {0}")]
    Random(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{
        build_artifact, BuildError, CircuitBuilder, WindowInstance, WindowRegisters,
    };

    fn empty(
        _builder: &mut CircuitBuilder,
        _instance: &WindowInstance<'_>,
        _registers: &WindowRegisters<'_>,
    ) -> Result<(), BuildError> {
        Ok(())
    }

    #[test]
    fn sample_seed_derivation_is_reproducible_and_bound() {
        let first = derive_sample_seed([1; 32], [2; 32]);
        assert_eq!(first, derive_sample_seed([1; 32], [2; 32]));
        assert_ne!(first, derive_sample_seed([1; 32], [3; 32]));
    }

    #[test]
    fn fixed_replay_seed_reproduces_the_record() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let artifact = build_artifact(Track::NeutralAtom, empty).unwrap();
        let options = EvaluationOptions {
            track: Track::NeutralAtom,
            shots: 64,
            replay_seed: Some([7; 32]),
        };
        let first = evaluate_artifact(&artifact, &options).unwrap();
        let second = evaluate_artifact(&artifact, &options).unwrap();
        assert_eq!(
            serde_json::to_vec(&first.record).unwrap(),
            serde_json::to_vec(&second.record).unwrap()
        );
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }

    #[test]
    fn track_mismatch_rejects_before_scoring() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let artifact = build_artifact(Track::NeutralAtom, empty).unwrap();
        let error = evaluate_artifact(
            &artifact,
            &EvaluationOptions {
                track: Track::TrappedIon,
                shots: 64,
                replay_seed: Some([0; 32]),
            },
        )
        .unwrap_err();
        assert!(matches!(error, EvaluationError::TrackMismatch { .. }));
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }
}
