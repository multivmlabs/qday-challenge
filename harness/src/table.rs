//! Opaque logical tables and the closed derived-view expression language.

use crate::circuit::TableId;
use alloy_primitives::U256;
use serde::{Deserialize, Serialize};
use std::marker::PhantomData;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableEntryType {
    Affine,
    Infinity,
    FieldTuple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    pub window_bits: usize,
    pub entries: usize,
    pub entry_qubits: usize,
    pub entry_type: TableEntryType,
}

impl TableSchema {
    pub fn validate(&self) -> Result<(), TableError> {
        if self.window_bits == 0 || self.window_bits >= usize::BITS as usize {
            return Err(TableError::InvalidSchema(
                "window_bits is out of range".into(),
            ));
        }
        if self.entries != 1usize << self.window_bits {
            return Err(TableError::InvalidSchema(
                "entry count must equal 2^window_bits".into(),
            ));
        }
        if self.entry_qubits == 0 {
            return Err(TableError::InvalidSchema(
                "entry width must be nonzero".into(),
            ));
        }
        match self.entry_type {
            TableEntryType::Affine if self.entry_qubits != 512 => {
                return Err(TableError::InvalidSchema(
                    "an affine entry must contain two 256-bit coordinates".into(),
                ));
            }
            TableEntryType::FieldTuple if !self.entry_qubits.is_multiple_of(256) => {
                return Err(TableError::InvalidSchema(
                    "a field tuple width must be a multiple of 256 bits".into(),
                ));
            }
            TableEntryType::Infinity => {
                return Err(TableError::InvalidSchema(
                    "infinity is encoded as the zero row of an affine table".into(),
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffinePointEntry;

#[derive(Debug, PartialEq, Eq)]
pub struct OpaqueTableHandle<T> {
    id: TableId,
    schema: TableSchema,
    marker: PhantomData<fn() -> T>,
}

impl<T> Clone for OpaqueTableHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for OpaqueTableHandle<T> {}

impl<T> OpaqueTableHandle<T> {
    pub(crate) fn new(id: TableId, schema: TableSchema) -> Self {
        Self {
            id,
            schema,
            marker: PhantomData,
        }
    }

    pub fn schema(&self) -> &TableSchema {
        &self.schema
    }
    pub(crate) fn id(&self) -> TableId {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "args")]
pub enum TableExpr {
    PointX,
    PointY,
    FieldAddConst(Box<TableExpr>, U256),
    FieldMulConst(Box<TableExpr>, U256),
    FieldAdd(Box<TableExpr>, Box<TableExpr>),
    FieldMul(Box<TableExpr>, Box<TableExpr>),
    Neg(Box<TableExpr>),
    Tuple(Vec<TableExpr>),
}

impl TableExpr {
    pub const fn point_x() -> Self {
        Self::PointX
    }
    pub const fn point_y() -> Self {
        Self::PointY
    }
    pub fn field_add_const(expr: Self, value: U256) -> Self {
        Self::FieldAddConst(Box::new(expr), value)
    }
    pub fn field_mul_const(expr: Self, value: U256) -> Self {
        Self::FieldMulConst(Box::new(expr), value)
    }
    pub fn field_add(left: Self, right: Self) -> Self {
        Self::FieldAdd(Box::new(left), Box::new(right))
    }
    pub fn field_mul(left: Self, right: Self) -> Self {
        Self::FieldMul(Box::new(left), Box::new(right))
    }
    #[allow(clippy::should_implement_trait)]
    pub fn neg(expr: Self) -> Self {
        Self::Neg(Box::new(expr))
    }
    pub fn tuple(items: impl IntoIterator<Item = Self>) -> Self {
        Self::Tuple(items.into_iter().collect())
    }

    /// Returns the output width after proving that scalar-only operators do
    /// not receive tuple operands. Every grammar production is total over a field.
    pub fn output_qubits(&self) -> Result<usize, TableError> {
        fn scalar(expr: &TableExpr) -> Result<(), TableError> {
            if expr.output_qubits()? == 256 {
                Ok(())
            } else {
                Err(TableError::TupleAsScalar)
            }
        }
        match self {
            Self::PointX | Self::PointY => Ok(256),
            Self::FieldAddConst(expr, _) | Self::FieldMulConst(expr, _) | Self::Neg(expr) => {
                scalar(expr)?;
                Ok(256)
            }
            Self::FieldAdd(left, right) | Self::FieldMul(left, right) => {
                scalar(left)?;
                scalar(right)?;
                Ok(256)
            }
            Self::Tuple(items) => {
                if items.is_empty() {
                    return Err(TableError::EmptyTuple);
                }
                let mut width = 0usize;
                for item in items {
                    width = width
                        .checked_add(item.output_qubits()?)
                        .ok_or(TableError::WidthOverflow)?;
                }
                Ok(width)
            }
        }
    }

    pub(crate) fn evaluate(
        &self,
        point: Option<(U256, U256)>,
        modulus: U256,
    ) -> Result<Vec<U256>, TableError> {
        fn scalar(values: Vec<U256>) -> Result<U256, TableError> {
            if values.len() == 1 {
                Ok(values[0])
            } else {
                Err(TableError::TupleAsScalar)
            }
        }
        let (x, y) = point.unwrap_or((U256::ZERO, U256::ZERO));
        Ok(match self {
            Self::PointX => vec![x],
            Self::PointY => vec![y],
            Self::FieldAddConst(expr, value) => {
                vec![add_mod(
                    scalar(expr.evaluate(point, modulus)?)?,
                    *value % modulus,
                    modulus,
                )]
            }
            Self::FieldMulConst(expr, value) => {
                vec![mul_mod(
                    scalar(expr.evaluate(point, modulus)?)?,
                    *value % modulus,
                    modulus,
                )]
            }
            Self::FieldAdd(left, right) => vec![add_mod(
                scalar(left.evaluate(point, modulus)?)?,
                scalar(right.evaluate(point, modulus)?)?,
                modulus,
            )],
            Self::FieldMul(left, right) => vec![mul_mod(
                scalar(left.evaluate(point, modulus)?)?,
                scalar(right.evaluate(point, modulus)?)?,
                modulus,
            )],
            Self::Neg(expr) => {
                let value = scalar(expr.evaluate(point, modulus)?)?;
                vec![if value == U256::ZERO {
                    U256::ZERO
                } else {
                    modulus - value
                }]
            }
            Self::Tuple(items) => {
                let mut output = Vec::new();
                for item in items {
                    output.extend(item.evaluate(point, modulus)?);
                }
                output
            }
        })
    }
}

fn add_mod(left: U256, right: U256, modulus: U256) -> U256 {
    let (sum, overflow) = left.overflowing_add(right);
    if overflow || sum >= modulus {
        sum.wrapping_sub(modulus)
    } else {
        sum
    }
}

fn mul_mod(left: U256, right: U256, modulus: U256) -> U256 {
    left.mul_mod(right, modulus)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedView {
    pub id: TableId,
    pub base: TableId,
    pub expr: TableExpr,
    pub schema: TableSchema,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TableError {
    #[error("invalid table schema: {0}")]
    InvalidSchema(String),
    #[error("tuple expression used where a scalar field was required")]
    TupleAsScalar,
    #[error("derived tuple must contain at least one field")]
    EmptyTuple,
    #[error("derived table width overflow")]
    WidthOverflow,
    #[error("unknown table t{0}")]
    UnknownTable(u64),
    #[error("derived views must be based directly on the affine base table")]
    DerivedBaseMustBeAffine,
    #[error("resolved entry has the wrong width")]
    WrongResolvedWidth,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> U256 {
        U256::from_str_radix(
            "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F",
            16,
        )
        .unwrap()
    }

    #[test]
    fn standard_three_x_view() {
        let gx = U256::from_str_radix(
            "79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798",
            16,
        )
        .unwrap();
        let expr = TableExpr::field_mul_const(TableExpr::point_x(), U256::from(3));
        assert_eq!(expr.output_qubits().unwrap(), 256);
        assert_eq!(
            expr.evaluate(Some((gx, U256::ZERO)), p()).unwrap(),
            vec![gx.mul_mod(U256::from(3), p())]
        );
    }

    #[test]
    fn tuple_is_flattened_and_typed() {
        let expr = TableExpr::tuple([TableExpr::point_x(), TableExpr::point_y()]);
        assert_eq!(expr.output_qubits().unwrap(), 512);
        let bad = TableExpr::field_mul_const(expr, U256::from(2));
        assert_eq!(bad.output_qubits(), Err(TableError::TupleAsScalar));
    }
}
