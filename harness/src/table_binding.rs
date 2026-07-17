//! Trusted lazy bindings for the opaque logical table.

use crate::builder::{CurveParameters, TableDeclaration};
use crate::circuit::TableId;
use crate::table::{TableError, TableExpr};
use crate::weierstrass_elliptic_curve::WeierstrassEllipticCurve;
use alloy_primitives::U256;
use sha3::digest::{ExtendableOutput, Update, XofReader};
use std::collections::HashMap;

pub type TableSeed = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedValue {
    pub width_bits: usize,
    pub limbs: Vec<u64>,
}

impl ResolvedValue {
    pub fn from_fields(fields: &[U256]) -> Self {
        let mut limbs = Vec::with_capacity(fields.len() * 4);
        for field in fields {
            let bytes = field.to_le_bytes::<32>();
            for chunk in bytes.chunks_exact(8) {
                limbs.push(u64::from_le_bytes(chunk.try_into().unwrap()));
            }
        }
        Self {
            width_bits: fields.len() * 256,
            limbs,
        }
    }

    pub fn bit(&self, index: usize) -> bool {
        index < self.width_bits && ((self.limbs[index / 64] >> (index % 64)) & 1) != 0
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct CacheKey {
    seed: TableSeed,
    table: TableId,
    index: u32,
}

pub struct TableResolver {
    parameters: CurveParameters,
    curve: WeierstrassEllipticCurve,
    tables: HashMap<TableId, TableDeclaration>,
    point_cache: HashMap<(TableSeed, u32), Option<(U256, U256)>>,
    value_cache: HashMap<CacheKey, ResolvedValue>,
}

impl TableResolver {
    pub fn new(parameters: CurveParameters, declarations: &[TableDeclaration]) -> Self {
        let curve = WeierstrassEllipticCurve {
            a: parameters.a,
            b: parameters.b,
            gx: parameters.generator_x,
            gy: parameters.generator_y,
            modulus: parameters.modulus,
            order: parameters.order,
        };
        Self {
            parameters,
            curve,
            tables: declarations
                .iter()
                .cloned()
                .map(|table| (table.id, table))
                .collect(),
            point_cache: HashMap::new(),
            value_cache: HashMap::new(),
        }
    }

    pub fn resolve(
        &mut self,
        seed: TableSeed,
        table: TableId,
        index: u32,
    ) -> Result<ResolvedValue, TableError> {
        let key = CacheKey { seed, table, index };
        if let Some(value) = self.value_cache.get(&key) {
            return Ok(value.clone());
        }
        let declaration = self
            .tables
            .get(&table)
            .cloned()
            .ok_or(TableError::UnknownTable(table.0))?;
        if index as usize >= declaration.schema.entries {
            return Err(TableError::InvalidSchema(format!(
                "index {index} exceeds table cardinality"
            )));
        }
        let point = self.resolve_base_point(seed, index);
        let fields = match declaration.expr.as_ref() {
            None => match point {
                Some((x, y)) => vec![x, y],
                None => vec![U256::ZERO, U256::ZERO],
            },
            Some(expression) => evaluate(expression, point, self.parameters.modulus)?,
        };
        let value = ResolvedValue::from_fields(&fields);
        if value.width_bits != declaration.schema.entry_qubits {
            return Err(TableError::WrongResolvedWidth);
        }
        self.value_cache.insert(key, value.clone());
        Ok(value)
    }

    pub fn resolve_base_point(&mut self, seed: TableSeed, index: u32) -> Option<(U256, U256)> {
        if index == 0 {
            return None;
        }
        if let Some(point) = self.point_cache.get(&(seed, index)) {
            return *point;
        }
        let scalar = hash_to_nonzero_scalar(seed, index, self.parameters.order);
        let point = Some(self.curve.mul(
            self.parameters.generator_x,
            self.parameters.generator_y,
            scalar,
        ));
        self.point_cache.insert((seed, index), point);
        point
    }

    pub fn curve(&self) -> &WeierstrassEllipticCurve {
        &self.curve
    }
}

fn evaluate(
    expression: &TableExpr,
    point: Option<(U256, U256)>,
    modulus: U256,
) -> Result<Vec<U256>, TableError> {
    expression.evaluate(point, modulus)
}

pub fn hash_to_nonzero_scalar(seed: TableSeed, index: u32, order: U256) -> U256 {
    debug_assert!(index != 0);
    let upper = order - U256::from(1);
    let mut hasher = sha3::Shake256::default();
    hasher.update(b"base-table-entry\0");
    hasher.update(&seed);
    hasher.update(&index.to_le_bytes());
    let mut reader = hasher.finalize_xof();
    loop {
        let mut bytes = [0u8; 32];
        reader.read(&mut bytes);
        let candidate = U256::from_le_bytes(bytes);
        if candidate < upper {
            return candidate + U256::from(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{TableEntryType, TableSchema};

    fn declarations() -> Vec<TableDeclaration> {
        let schema = TableSchema {
            window_bits: 3,
            entries: 8,
            entry_qubits: 512,
            entry_type: TableEntryType::Affine,
        };
        vec![
            TableDeclaration {
                id: TableId(0),
                base: None,
                schema,
                expr: None,
            },
            TableDeclaration {
                id: TableId(1),
                base: Some(TableId(0)),
                schema: TableSchema {
                    entry_qubits: 256,
                    entry_type: TableEntryType::FieldTuple,
                    ..schema
                },
                expr: Some(TableExpr::field_mul_const(
                    TableExpr::point_x(),
                    U256::from(3),
                )),
            },
        ]
    }

    #[test]
    fn infinity_and_repeat_consistency() {
        let mut resolver = TableResolver::new(CurveParameters::secp256k1(), &declarations());
        let seed = [9u8; 32];
        assert_eq!(
            resolver.resolve(seed, TableId(0), 0).unwrap(),
            ResolvedValue::from_fields(&[U256::ZERO, U256::ZERO])
        );
        let first = resolver.resolve(seed, TableId(0), 5).unwrap();
        assert_eq!(first, resolver.resolve(seed, TableId(0), 5).unwrap());
    }

    #[test]
    fn derived_three_x_matches_base() {
        let mut resolver = TableResolver::new(CurveParameters::secp256k1(), &declarations());
        let seed = [4u8; 32];
        let point = resolver.resolve_base_point(seed, 2).unwrap();
        let view = resolver.resolve(seed, TableId(1), 2).unwrap();
        assert_eq!(
            view,
            ResolvedValue::from_fields(&[point
                .0
                .mul_mod(U256::from(3), CurveParameters::secp256k1().modulus)])
        );
    }
}
