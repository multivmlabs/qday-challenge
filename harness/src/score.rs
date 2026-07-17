//! Exact weighted-work and error-adjusted score calculation.

use crate::circuit::OperationType;
use crate::profiles::{HardwareProfile, ProfileError, Rational};
use serde::Serialize;
use std::collections::BTreeMap;

pub const LOOKUP_CCX_EQUIVALENTS: u128 = 1 << 16;
pub const MAX_ERROR_NUMERATOR: u64 = 2;
pub const MAX_ERROR_DENOMINATOR: u64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionTotals {
    pub shots: u64,
    pub ordinary: [u128; OperationType::COUNT],
    pub forward_lookups: u128,
}

impl ExecutionTotals {
    pub fn new(shots: u64) -> Self {
        Self {
            shots,
            ordinary: [0; OperationType::COUNT],
            forward_lookups: 0,
        }
    }
    pub fn add(&mut self, kind: OperationType, executions: u64) {
        self.ordinary[kind as usize] += executions as u128;
    }
    pub fn count(&self, kind: OperationType) -> u128 {
        self.ordinary[kind as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FailureCounts {
    pub classical: u64,
    pub phase: u64,
    pub ancilla: u64,
    pub union: u64,
}

impl FailureCounts {
    pub fn max_accepted(shots: u64) -> u64 {
        shots.saturating_mul(MAX_ERROR_NUMERATOR) / MAX_ERROR_DENOMINATOR
    }
    pub fn accepted(self, shots: u64) -> bool {
        self.union <= Self::max_accepted(shots)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactScore {
    pub mean_weighted_work: Rational,
    pub success_probability: Rational,
    pub score: Rational,
}

pub fn calculate_score(
    profile: &HardwareProfile,
    peak_qubits: usize,
    totals: &ExecutionTotals,
    failures: FailureCounts,
) -> Result<ExactScore, ScoreError> {
    if totals.shots == 0 {
        return Err(ScoreError::NoShots);
    }
    if failures.union > totals.shots {
        return Err(ScoreError::TooManyFailures);
    }
    let total_work = weighted_work_total(profile, totals)?;
    let mean_weighted_work = total_work
        .checked_div(Rational::new(totals.shots as u128, 1))
        .ok_or(ScoreError::Overflow)?;
    let success_probability = Rational::new(
        (totals.shots - failures.union) as u128,
        totals.shots as u128,
    );
    if success_probability == Rational::ZERO {
        return Err(ScoreError::ZeroSuccess);
    }
    let width_work = mean_weighted_work
        .checked_mul_u128(peak_qubits as u128)
        .ok_or(ScoreError::Overflow)?;
    let score = width_work
        .checked_div(success_probability)
        .ok_or(ScoreError::Overflow)?;
    Ok(ExactScore {
        mean_weighted_work,
        success_probability,
        score,
    })
}

pub fn weighted_work_total(
    profile: &HardwareProfile,
    totals: &ExecutionTotals,
) -> Result<Rational, ScoreError> {
    let mut total = Rational::ZERO;
    for value in 0..OperationType::COUNT {
        let kind = OperationType::from_u32(value as u32).expect("operation index");
        if matches!(kind, OperationType::Lookup | OperationType::Unlookup) {
            continue;
        }
        let term = profile
            .weight(kind)?
            .checked_mul_u128(totals.count(kind))
            .ok_or(ScoreError::Overflow)?;
        total = total.checked_add(term).ok_or(ScoreError::Overflow)?;
    }
    let lookup = Rational::ONE
        .checked_mul_u128(
            totals
                .forward_lookups
                .checked_mul(LOOKUP_CCX_EQUIVALENTS)
                .ok_or(ScoreError::Overflow)?,
        )
        .ok_or(ScoreError::Overflow)?;
    total.checked_add(lookup).ok_or(ScoreError::Overflow)
}

#[derive(Clone, Debug, Serialize)]
pub struct ResultRecord {
    pub challenge: String,
    pub challenge_version: String,
    pub profile: String,
    pub window_bits: usize,
    pub logical_table_entries: usize,
    pub table_bindings: u64,
    pub shots: u64,
    pub max_sampled_error_rate: f64,
    pub max_failed_shots: u64,
    pub peak_qubits: usize,
    pub successful_shots: u64,
    pub failed_shots: u64,
    pub classical_failure_shots: u64,
    pub phase_failure_shots: u64,
    pub ancilla_failure_shots: u64,
    pub p_succ: f64,
    pub average_forward_lookups: f64,
    pub average_lookup_ccx_equivalents: f64,
    pub average_weighted_work_units: f64,
    pub score: f64,
    pub average_executed_ordinary_operator_counts: BTreeMap<String, f64>,
    pub artifact_identity_sha256: String,
    pub artifact_sample_shake256_256: String,
    pub sample_seed: String,
    pub sample_seed_source: String,
    pub weights_version: String,
    pub record_signature_sha256: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ScoreError {
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("score arithmetic overflow")]
    Overflow,
    #[error("shot population must be nonzero")]
    NoShots,
    #[error("failed-shot union exceeds the population")]
    TooManyFailures,
    #[error("score is undefined when no shot succeeds")]
    ZeroSuccess,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::Track;

    #[test]
    fn one_cx_and_one_lookup_have_closed_form_cost() {
        let profile = HardwareProfile::for_track(Track::TrappedIon).unwrap();
        let mut totals = ExecutionTotals::new(1);
        totals.add(OperationType::CX, 1);
        totals.forward_lookups = 1;
        let work = weighted_work_total(&profile, &totals).unwrap();
        assert_eq!(work, Rational::new(196_609, 3));
    }

    #[test]
    fn success_and_score_formula() {
        let profile = HardwareProfile::for_track(Track::NeutralAtom).unwrap();
        let mut totals = ExecutionTotals::new(100);
        totals.add(OperationType::CCX, 200);
        let exact = calculate_score(
            &profile,
            10,
            &totals,
            FailureCounts {
                union: 1,
                ..FailureCounts::default()
            },
        )
        .unwrap();
        assert_eq!(exact.mean_weighted_work, Rational::new(2, 1));
        assert_eq!(exact.success_probability, Rational::new(99, 100));
        assert_eq!(exact.score, Rational::new(2000, 99));
    }

    #[test]
    fn official_threshold_is_2097() {
        assert_eq!(FailureCounts::max_accepted(1 << 20), 2_097);
    }
}
