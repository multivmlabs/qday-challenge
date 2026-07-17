//! Canonical, track-bound artifact framing.

use crate::builder::{
    CurveParameters, QubitLifetime, RegisterDeclaration, RegisterRole, TableDeclaration, Track,
};
use crate::circuit::{BitId, LeaseId, Op, OperationType, QubitId, RegisterId, TableId};
use crate::lease::LookupMeta;
use crate::table::TableSchema;
use crate::{CHALLENGE_NAME, CHALLENGE_VERSION, MAX_EXECUTION_OPS};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use sha3::digest::{ExtendableOutput, Update, XofReader};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"HWART1Z\0";
const CANONICAL_DOMAIN: &[u8] = b"hardware-challenge-artifact-v1\0";
const HEADER_LIMIT: usize = 16 * 1024 * 1024;
const ZSTD_WINDOW_LOG_MAX: u32 = 27;
const OP_RECORD_BYTES: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ArtifactMetadata {
    format_version: u32,
    challenge: String,
    challenge_version: String,
    track: Track,
    curve: CurveParameters,
    table_schema: TableSchema,
    instance_id: [u8; 32],
    registers: Vec<RegisterDeclaration>,
    tables: Vec<TableDeclaration>,
    leases: Vec<LookupMeta>,
    qubit_lifetimes: Vec<QubitLifetime>,
    peak_qubits: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub format_version: u32,
    pub challenge: String,
    pub challenge_version: String,
    pub track: Track,
    pub curve: CurveParameters,
    pub table_schema: TableSchema,
    pub instance_id: [u8; 32],
    pub registers: Vec<RegisterDeclaration>,
    pub tables: Vec<TableDeclaration>,
    pub leases: Vec<LookupMeta>,
    pub qubit_lifetimes: Vec<QubitLifetime>,
    pub operations: Vec<Op>,
    pub peak_qubits: usize,
}

impl Artifact {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        track: Track,
        curve: CurveParameters,
        table_schema: TableSchema,
        instance_id: [u8; 32],
        registers: Vec<RegisterDeclaration>,
        tables: Vec<TableDeclaration>,
        leases: Vec<LookupMeta>,
        qubit_lifetimes: Vec<QubitLifetime>,
        operations: Vec<Op>,
        peak_qubits: usize,
    ) -> Self {
        Self {
            format_version: 1,
            challenge: CHALLENGE_NAME.into(),
            challenge_version: CHALLENGE_VERSION.into(),
            track,
            curve,
            table_schema,
            instance_id,
            registers,
            tables,
            leases,
            qubit_lifetimes,
            operations,
            peak_qubits,
        }
    }

    pub fn public_registers(&self) -> impl Iterator<Item = &RegisterDeclaration> {
        self.registers
            .iter()
            .filter(|register| register.role == RegisterRole::PublicInputOutput)
    }

    fn metadata(&self) -> ArtifactMetadata {
        ArtifactMetadata {
            format_version: self.format_version,
            challenge: self.challenge.clone(),
            challenge_version: self.challenge_version.clone(),
            track: self.track,
            curve: self.curve,
            table_schema: self.table_schema,
            instance_id: self.instance_id,
            registers: self.registers.clone(),
            tables: self.tables.clone(),
            leases: self.leases.clone(),
            qubit_lifetimes: self.qubit_lifetimes.clone(),
            peak_qubits: self.peak_qubits,
        }
    }

    fn canonical_header(&self) -> Result<Vec<u8>, ArtifactError> {
        serde_json::to_vec(&self.metadata()).map_err(ArtifactError::Json)
    }

    fn for_each_canonical_chunk(
        &self,
        mut consume: impl FnMut(&[u8]),
    ) -> Result<(), ArtifactError> {
        let header = self.canonical_header()?;
        consume(CANONICAL_DOMAIN);
        consume(&(header.len() as u64).to_le_bytes());
        consume(&header);
        consume(&(self.operations.len() as u64).to_le_bytes());
        for operation in &self.operations {
            consume(&encode_op(operation));
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, ArtifactError> {
        let mut bytes = Vec::new();
        self.for_each_canonical_chunk(|chunk| bytes.extend_from_slice(chunk))?;
        Ok(bytes)
    }

    pub fn identity_sha256(&self) -> Result<[u8; 32], ArtifactError> {
        let mut hasher = sha2::Sha256::new();
        self.for_each_canonical_chunk(|chunk| sha2::Digest::update(&mut hasher, chunk))?;
        Ok(hasher.finalize().into())
    }

    pub fn sample_hash_shake256(&self) -> Result<[u8; 32], ArtifactError> {
        let mut hasher = sha3::Shake256::default();
        self.for_each_canonical_chunk(|chunk| hasher.update(chunk))?;
        let mut output = [0u8; 32];
        XofReader::read(&mut hasher.finalize_xof(), &mut output);
        Ok(output)
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), ArtifactError> {
        let header = self.canonical_header()?;
        if header.len() > HEADER_LIMIT {
            return Err(ArtifactError::HeaderTooLarge(header.len()));
        }
        let temporary = path.with_extension("bin.tmp");
        let mut writer = BufWriter::new(File::create(&temporary)?);
        writer.write_all(MAGIC)?;
        writer.write_all(&(header.len() as u64).to_le_bytes())?;
        writer.write_all(&header)?;
        writer.write_all(&(self.operations.len() as u64).to_le_bytes())?;
        let mut encoder = zstd::stream::write::Encoder::new(writer, 3)?;
        for operation in &self.operations {
            encoder.write_all(&encode_op(operation))?;
        }
        let mut writer = encoder.finish()?;
        writer.flush()?;
        drop(writer);
        fs::rename(temporary, path)?;
        Ok(())
    }

    pub fn read_from_path(path: &Path) -> Result<Self, ArtifactError> {
        let mut reader = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(ArtifactError::BadMagic);
        }
        let mut size = [0u8; 8];
        reader.read_exact(&mut size)?;
        let header_len = u64::from_le_bytes(size) as usize;
        if header_len > HEADER_LIMIT {
            return Err(ArtifactError::HeaderTooLarge(header_len));
        }
        let mut header = vec![0u8; header_len];
        reader.read_exact(&mut header)?;
        let metadata: ArtifactMetadata =
            serde_json::from_slice(&header).map_err(ArtifactError::Json)?;
        if serde_json::to_vec(&metadata).map_err(ArtifactError::Json)? != header {
            return Err(ArtifactError::NonCanonicalMetadata);
        }
        reader.read_exact(&mut size)?;
        let operation_count = u64::from_le_bytes(size);
        if operation_count > MAX_EXECUTION_OPS as u64 {
            return Err(ArtifactError::TooManyOperations(operation_count));
        }
        let mut decoder = zstd::stream::read::Decoder::new(reader)?;
        decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
        let mut operations = Vec::with_capacity(operation_count as usize);
        let mut record = [0u8; OP_RECORD_BYTES];
        for index in 0..operation_count {
            decoder
                .read_exact(&mut record)
                .map_err(|error| ArtifactError::MalformedOperation(index, error.to_string()))?;
            operations.push(
                decode_op(&record)
                    .map_err(|error| ArtifactError::MalformedOperation(index, error))?,
            );
        }
        let mut extra = [0u8; 1];
        if decoder.read(&mut extra)? != 0 {
            return Err(ArtifactError::TrailingData);
        }
        Ok(Self {
            format_version: metadata.format_version,
            challenge: metadata.challenge,
            challenge_version: metadata.challenge_version,
            track: metadata.track,
            curve: metadata.curve,
            table_schema: metadata.table_schema,
            instance_id: metadata.instance_id,
            registers: metadata.registers,
            tables: metadata.tables,
            leases: metadata.leases,
            qubit_lifetimes: metadata.qubit_lifetimes,
            operations,
            peak_qubits: metadata.peak_qubits,
        })
    }
}

fn encode_op(operation: &Op) -> [u8; OP_RECORD_BYTES] {
    let mut output = [0u8; OP_RECORD_BYTES];
    output[0] = operation.kind as u8;
    for (index, value) in [
        operation.q_control2.0,
        operation.q_control1.0,
        operation.q_target.0,
        operation.c_target.0,
        operation.c_condition.0,
        operation.r_target.0,
        operation.r_target2.0,
        operation.table.0,
        operation.lease.0,
    ]
    .into_iter()
    .enumerate()
    {
        let offset = 8 + index * 8;
        output[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    output
}

fn decode_op(record: &[u8; OP_RECORD_BYTES]) -> Result<Op, String> {
    if record[1..8].iter().any(|byte| *byte != 0) {
        return Err("nonzero reserved operation bytes".into());
    }
    let read = |index: usize| {
        let offset = 8 + index * 8;
        u64::from_le_bytes(record[offset..offset + 8].try_into().unwrap())
    };
    let operation = Op {
        kind: OperationType::from_u32(record[0] as u32)
            .ok_or_else(|| format!("unknown operation kind {}", record[0]))?,
        q_control2: QubitId(read(0)),
        q_control1: QubitId(read(1)),
        q_target: QubitId(read(2)),
        c_target: BitId(read(3)),
        c_condition: BitId(read(4)),
        r_target: RegisterId(read(5)),
        r_target2: RegisterId(read(6)),
        table: TableId(read(7)),
        lease: LeaseId(read(8)),
    };
    operation.validate_result()?;
    Ok(operation)
}

#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("artifact metadata JSON is invalid: {0}")]
    Json(serde_json::Error),
    #[error("artifact magic/version is invalid")]
    BadMagic,
    #[error("artifact metadata header is too large: {0} bytes")]
    HeaderTooLarge(usize),
    #[error("artifact metadata is not canonically encoded")]
    NonCanonicalMetadata,
    #[error("artifact declares {0} operations, exceeding the limit")]
    TooManyOperations(u64),
    #[error("malformed operation {0}: {1}")]
    MalformedOperation(u64, String),
    #[error("artifact contains trailing data")]
    TrailingData,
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
    fn artifact_round_trip_and_hash_changes() {
        let _environment = crate::TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("HARDWARE_WINDOW_BITS", "1");
        let artifact = build_artifact(Track::NeutralAtom, empty).unwrap();
        let path =
            std::env::temp_dir().join(format!("hardware-artifact-{}.bin", std::process::id()));
        artifact.write_to_path(&path).unwrap();
        let decoded = Artifact::read_from_path(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(artifact, decoded);
        assert_eq!(
            artifact.identity_sha256().unwrap(),
            decoded.identity_sha256().unwrap()
        );

        let mut changed = decoded;
        let mut op = Op::empty();
        op.kind = OperationType::X;
        op.q_target = QubitId(0);
        changed.operations.push(op);
        assert_ne!(
            artifact.sample_hash_shake256().unwrap(),
            changed.sample_hash_shake256().unwrap()
        );
        std::env::remove_var("HARDWARE_WINDOW_BITS");
    }
}
