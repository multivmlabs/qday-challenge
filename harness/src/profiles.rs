//! Frozen exact-rational hardware profiles.

use crate::builder::Track;
use crate::circuit::OperationType;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rational {
    numerator: u128,
    denominator: u128,
}

impl Rational {
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };
    pub const ONE: Self = Self {
        numerator: 1,
        denominator: 1,
    };

    pub fn new(numerator: u128, denominator: u128) -> Self {
        assert_ne!(denominator, 0);
        if numerator == 0 {
            return Self::ZERO;
        }
        let divisor = gcd(numerator, denominator);
        Self {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        }
    }
    pub const fn numerator(self) -> u128 {
        self.numerator
    }
    pub const fn denominator(self) -> u128 {
        self.denominator
    }
    pub fn to_f64(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
    pub fn checked_add(self, right: Self) -> Option<Self> {
        let common = gcd(self.denominator, right.denominator);
        let left_factor = right.denominator / common;
        let right_factor = self.denominator / common;
        let left_scaled = self.numerator.checked_mul(left_factor)?;
        let right_scaled = right.numerator.checked_mul(right_factor)?;
        Some(Self::new(
            left_scaled.checked_add(right_scaled)?,
            self.denominator.checked_mul(left_factor)?,
        ))
    }
    pub fn checked_mul_u128(self, value: u128) -> Option<Self> {
        let common = gcd(value, self.denominator);
        Some(Self::new(
            self.numerator.checked_mul(value / common)?,
            self.denominator / common,
        ))
    }
    pub fn checked_div(self, right: Self) -> Option<Self> {
        if right.numerator == 0 {
            return None;
        }
        let numerator_common = gcd(self.numerator, right.numerator);
        let denominator_common = gcd(right.denominator, self.denominator);
        Some(Self::new(
            (self.numerator / numerator_common)
                .checked_mul(right.denominator / denominator_common)?,
            (self.denominator / denominator_common)
                .checked_mul(right.numerator / numerator_common)?,
        ))
    }
}

const fn gcd(mut left: u128, mut right: u128) -> u128 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

#[derive(Clone, Debug)]
pub struct HardwareProfile {
    pub id: String,
    pub track: Track,
    raw_duration: BTreeMap<OperationType, u64>,
}

impl HardwareProfile {
    pub fn for_track(track: Track) -> Result<Self, ProfileError> {
        let source = match track {
            Track::NeutralAtom => include_str!("../../profiles/neutral-atom-v1.0.json"),
            Track::TrappedIon => include_str!("../../profiles/trapped-ion-qccd-v1.0.json"),
            Track::Superconducting => include_str!("../../profiles/superconducting-v1.0.json"),
        };
        let json: ProfileJson = serde_json::from_str(source)?;
        let parsed_track: Track = json
            .track
            .parse()
            .map_err(|_| ProfileError::Track(json.track.clone()))?;
        if parsed_track != track {
            return Err(ProfileError::Track(json.track));
        }
        validate_derivation(track, &json)?;
        let mut raw_duration = BTreeMap::new();
        for (name, duration) in json.raw_duration {
            let kind = OperationType::from_name(&name).ok_or(ProfileError::Operator(name))?;
            raw_duration.insert(kind, duration);
        }
        let profile = Self {
            id: json.id,
            track,
            raw_duration,
        };
        if profile.weight(OperationType::CCX)? != Rational::ONE {
            return Err(ProfileError::Normalization);
        }
        Ok(profile)
    }

    pub fn raw_duration(&self, kind: OperationType) -> u64 {
        self.raw_duration.get(&kind).copied().unwrap_or(0)
    }

    pub fn weight(&self, kind: OperationType) -> Result<Rational, ProfileError> {
        let ccx = self.raw_duration(OperationType::CCX);
        if ccx == 0 {
            return Err(ProfileError::Normalization);
        }
        Ok(Rational::new(self.raw_duration(kind) as u128, ccx as u128))
    }
}

#[derive(Deserialize)]
struct ProfileJson {
    id: String,
    track: String,
    #[allow(dead_code)]
    units: String,
    primitives: BTreeMap<String, u64>,
    raw_duration: BTreeMap<String, u64>,
    #[allow(dead_code)]
    derivation: String,
}

fn primitive(json: &ProfileJson, name: &str) -> Result<u64, ProfileError> {
    json.primitives
        .get(name)
        .copied()
        .ok_or_else(|| ProfileError::Primitive(name.into()))
}

fn validate_derivation(track: Track, json: &ProfileJson) -> Result<(), ProfileError> {
    let t1 = primitive(json, "t1")?;
    let mut expected = BTreeMap::from([("NEG", 0), ("X", t1), ("Z", 0)]);
    match track {
        Track::NeutralAtom => {
            let cz = primitive(json, "t_cz")?;
            let ccz = primitive(json, "t_ccz")?;
            let cx = 2 * t1 + cz;
            let ccx = 2 * t1 + ccz;
            expected.extend([
                ("CZ", cz),
                ("CX", cx),
                ("CCZ", ccz),
                ("CCX", ccx),
                ("SWAP", 3 * cx),
                ("R", primitive(json, "t_r")?),
                ("HMR", primitive(json, "t_hmr")?),
            ]);
        }
        Track::TrappedIon => {
            let ms = primitive(json, "t_ms")?;
            let cx = ms + 2 * t1;
            let ccz = 3 * ms + 4 * t1;
            let ccx = ccz + 2 * t1;
            expected.extend([
                ("CZ", ms),
                ("CX", cx),
                ("CCZ", ccz),
                ("CCX", ccx),
                ("SWAP", 3 * cx),
                ("R", primitive(json, "t_r")?),
                (
                    "HMR",
                    t1 + primitive(json, "t_m")? + primitive(json, "t_r")?,
                ),
            ]);
        }
        Track::Superconducting => {
            let cz = primitive(json, "t_cz")?;
            let cx = cz + 2 * t1;
            let ccz = 6 * cx;
            let ccx = ccz + 2 * t1;
            expected.extend([
                ("CZ", cz),
                ("CX", cx),
                ("CCZ", ccz),
                ("CCX", ccx),
                ("SWAP", 3 * cx),
                ("R", primitive(json, "t_r")?),
                (
                    "HMR",
                    t1 + primitive(json, "t_m")? + primitive(json, "t_r")?,
                ),
            ]);
        }
    }
    for (operator, duration) in expected {
        let actual = json.raw_duration.get(operator).copied();
        if actual != Some(duration) {
            return Err(ProfileError::Derivation {
                operator: operator.into(),
                expected: duration,
                actual,
            });
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("profile JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unknown profile track '{0}'")]
    Track(String),
    #[error("unknown profile operator '{0}'")]
    Operator(String),
    #[error("missing profile primitive '{0}'")]
    Primitive(String),
    #[error("profile derivation mismatch for {operator}: expected {expected}, got {actual:?}")]
    Derivation {
        operator: String,
        expected: u64,
        actual: Option<u64>,
    },
    #[error("profile must normalize CCX to one")]
    Normalization,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_is_exact_and_normalized() {
        for track in Track::ALL {
            let profile = HardwareProfile::for_track(track).unwrap();
            assert_eq!(profile.weight(OperationType::CCX).unwrap(), Rational::ONE);
        }
    }

    #[test]
    fn published_weights_match() {
        let neutral = HardwareProfile::for_track(Track::NeutralAtom).unwrap();
        assert!((neutral.weight(OperationType::CX).unwrap().to_f64() - 0.982775).abs() < 1e-6);
        let ion = HardwareProfile::for_track(Track::TrappedIon).unwrap();
        assert_eq!(ion.weight(OperationType::CX).unwrap(), Rational::new(1, 3));
        let sc = HardwareProfile::for_track(Track::Superconducting).unwrap();
        assert_eq!(
            sc.weight(OperationType::CCZ).unwrap(),
            Rational::new(54, 59)
        );
    }
}
