//! Structural lookup-lease state machine.

use crate::circuit::{BitId, LeaseId, RegisterId, TableId, NO_BIT};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupMeta {
    pub lease: LeaseId,
    pub table: TableId,
    pub index_register: RegisterId,
    pub output_register: RegisterId,
    pub condition: BitId,
    pub condition_stack: Vec<BitId>,
}

impl LookupMeta {
    pub fn unconditioned(
        lease: LeaseId,
        table: TableId,
        index_register: RegisterId,
        output_register: RegisterId,
    ) -> Self {
        Self {
            lease,
            table,
            index_register,
            output_register,
            condition: NO_BIT,
            condition_stack: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LeaseBook {
    live: BTreeMap<LeaseId, LookupMeta>,
    consumed: BTreeSet<LeaseId>,
}

impl LeaseBook {
    pub fn open(&mut self, meta: LookupMeta) -> Result<(), LeaseError> {
        if self.live.contains_key(&meta.lease) || self.consumed.contains(&meta.lease) {
            return Err(LeaseError::Duplicate(meta.lease));
        }
        self.live.insert(meta.lease, meta);
        Ok(())
    }

    pub fn consume(
        &mut self,
        lease: LeaseId,
        condition: BitId,
        condition_stack: &[BitId],
    ) -> Result<LookupMeta, LeaseError> {
        if self.consumed.contains(&lease) {
            return Err(LeaseError::DoubleConsume(lease));
        }
        let meta = self.live.remove(&lease).ok_or(LeaseError::Unknown(lease))?;
        if meta.condition != condition || meta.condition_stack != condition_stack {
            self.live.insert(lease, meta.clone());
            return Err(LeaseError::ConditionMismatch {
                lease,
                expected: meta.condition,
                actual: condition,
            });
        }
        self.consumed.insert(lease);
        Ok(meta)
    }

    pub fn live(&self, lease: LeaseId) -> Option<&LookupMeta> {
        self.live.get(&lease)
    }
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    pub fn finish(&self) -> Result<(), LeaseError> {
        if self.live.is_empty() {
            Ok(())
        } else {
            Err(LeaseError::Dangling(self.live.keys().copied().collect()))
        }
    }
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum LeaseError {
    #[error("lease l{0:?} was already declared")]
    Duplicate(LeaseId),
    #[error("unknown or unopened lease l{0:?}")]
    Unknown(LeaseId),
    #[error("lease l{0:?} was consumed twice")]
    DoubleConsume(LeaseId),
    #[error("lease l{lease:?} condition mismatch: expected {expected:?}, got {actual:?}")]
    ConditionMismatch {
        lease: LeaseId,
        expected: BitId,
        actual: BitId,
    },
    #[error("dangling lookup leases at end of artifact: {0:?}")]
    Dangling(Vec<LeaseId>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: u64) -> LookupMeta {
        LookupMeta::unconditioned(LeaseId(id), TableId(0), RegisterId(0), RegisterId(id + 1))
    }

    #[test]
    fn open_consume_finish() {
        let mut leases = LeaseBook::default();
        leases.open(meta(1)).unwrap();
        assert_eq!(leases.consume(LeaseId(1), NO_BIT, &[]).unwrap(), meta(1));
        leases.finish().unwrap();
    }

    #[test]
    fn rejects_double_consume() {
        let mut leases = LeaseBook::default();
        leases.open(meta(1)).unwrap();
        leases.consume(LeaseId(1), NO_BIT, &[]).unwrap();
        assert!(matches!(
            leases.consume(LeaseId(1), NO_BIT, &[]),
            Err(LeaseError::DoubleConsume(_))
        ));
    }

    #[test]
    fn rejects_dangling_lease() {
        let mut leases = LeaseBook::default();
        leases.open(meta(7)).unwrap();
        assert!(matches!(leases.finish(), Err(LeaseError::Dangling(_))));
    }
}
