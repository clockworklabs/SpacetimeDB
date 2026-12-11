//! The column types schemas may use, and what each type allows.
//!
//! Adding a type means a variant here, its facts below, and its values in
//! [`super::generate`]. The validator and the generator ask these facts
//! instead of matching on types themselves.

use spacetimedb_sats::{AlgebraicType, ArrayType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TypePlan {
    Bool,
    I64,
    U64,
    String,
    Bytes,
}

impl TypePlan {
    /// Every type, simplest first, so a draw of 0 picks the simplest.
    pub const ALL: &'static [TypePlan] = &[
        TypePlan::Bool,
        TypePlan::I64,
        TypePlan::U64,
        TypePlan::String,
        TypePlan::Bytes,
    ];

    pub fn to_algebraic(self) -> AlgebraicType {
        match self {
            Self::Bool => AlgebraicType::Bool,
            Self::I64 => AlgebraicType::I64,
            Self::U64 => AlgebraicType::U64,
            Self::String => AlgebraicType::String,
            Self::Bytes => AlgebraicType::Array(ArrayType {
                elem_ty: Box::new(AlgebraicType::U8),
            }),
        }
    }

    pub fn can_index(self) -> bool {
        match self {
            Self::Bool | Self::I64 | Self::U64 | Self::String | Self::Bytes => true,
        }
    }

    pub fn can_be_unique(self) -> bool {
        self.can_index()
    }

    /// Only integer columns can be filled by an auto-increment sequence.
    pub fn can_have_sequence(self) -> bool {
        match self {
            Self::I64 | Self::U64 => true,
            Self::Bool | Self::String | Self::Bytes => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_integers_take_sequences() {
        let with_sequence: Vec<TypePlan> = TypePlan::ALL
            .iter()
            .copied()
            .filter(|ty| ty.can_have_sequence())
            .collect();
        assert_eq!(with_sequence, vec![TypePlan::I64, TypePlan::U64]);
    }

    #[test]
    fn bytes_lower_to_u8_array() {
        assert_eq!(
            TypePlan::Bytes.to_algebraic(),
            AlgebraicType::Array(ArrayType {
                elem_ty: Box::new(AlgebraicType::U8)
            })
        );
    }
}
