//! Table indexes with specialized key types.
//!
//! Indexes could be implemented as `BTreeIndex<AlgebraicValue, RowPointer>` (and once were),
//! but that results in wasted memory and spurious comparisons and branches
//! because the keys must always be homogeneous at a more specific type than `AlgebraicValue`.
//!
//! As an optimization, we hoist the enum out of the keys to the index itself.
//! This is a sizeable improvement for integer keys,
//! as e.g. `u64::cmp` is much faster than `AlgebraicValue::cmp`.
//!
//! This results in some pretty ugly code, where types that would be structs
//! are instead enums with similar-looking variants for each specialized key type,
//! and methods that interact with those enums have matches with similar-looking arms.
//! Some day we may devise a better solution, but this is good enough for now.
//!
//! I (pgoldman 2024-02-05) suspect, but have not measured, that there's no real reason
//! to have a `ProductType` variant, which would apply to multi-column indexes.
//! I believe `ProductValue::cmp` to not be meaningfully faster than `AlgebraicValue::cmp`.
//! Eventually, we will likely want to compile comparison functions and representations
//! for `ProductValue`-keyed indexes which take advantage of type information,
//! since we know when creating the index the number and type of all the indexed columns.
//! This may involve a bytecode compiler, a tree of closures, or a native JIT.
//!
//! We also represent unique indices more compactly than non-unique ones, avoiding the multi-map.
//! Additionally, beyond our btree indices,
//! we support direct unique indices, where key are indices into `Vec`s.

use self::btree_index::{BTreeIndex, BTreeIndexRangeIter};
use self::bytes_key::{
    required_bytes_key_size, size_for_btree_bytes_key, size_for_hash_bytes_key, BytesKey, RangeCompatBytesKey,
};
use self::hash_index::HashIndex;
use self::index::Despecialize;
use self::same_key_entry::SameKeyEntryIter;
use self::unique_btree_index::{UniqueBTreeIndex, UniqueBTreeIndexRangeIter, UniquePointIter};
use self::unique_direct_fixed_cap_index::{UniqueDirectFixedCapIndex, UniqueDirectFixedCapIndexRangeIter};
use self::unique_direct_index::{ToFromUsize, UniqueDirectIndex, UniqueDirectIndexRangeIter};
use self::unique_hash_index::UniqueHashIndex;
use super::indexes::RowPointer;
use super::table::RowRef;
use crate::table::TableError;
use crate::{read_column::ReadColumn, static_assert_size};
use core::cmp::Ordering;
use core::ops::{Bound, Deref, RangeBounds};
use core::{fmt, iter};
use enum_as_inner::EnumAsInner;
use spacetimedb_primitives::{ColId, ColList};
use spacetimedb_sats::algebraic_value::de::{ValueDeserializeError, ValueDeserializer};
use spacetimedb_sats::algebraic_value::Packed;
use spacetimedb_sats::bsatn::{decode, from_reader};
use spacetimedb_sats::buffer::{DecodeError, DecodeResult};
use spacetimedb_sats::de::{self, DeserializeSeed, Error, ProductVisitor};
use spacetimedb_sats::memory_usage::MemoryUsage;
use spacetimedb_sats::product_value::InvalidFieldError;
use spacetimedb_sats::sum_value::SumTag;
use spacetimedb_sats::{
    i256, u256, AlgebraicType, AlgebraicValue, ProductType, ProductTypeElement, ProductValue, SumValue, WithTypespace,
    F32, F64,
};
use spacetimedb_schema::def::IndexAlgorithm;

mod btree_index;
mod bytes_key;
mod hash_index;
mod index;
mod key_size;
mod same_key_entry;
pub mod unique_btree_index;
pub mod unique_direct_fixed_cap_index;
pub mod unique_direct_index;
mod unique_hash_index;

pub use self::index::{Index, IndexCannotSeekRange, IndexSeekRangeResult, RangedIndex};
pub use self::key_size::KeySize;

// These dispatch and forwarding wrappers run for every indexed row. Inline their
// next methods so callers can optimize through both wrapper layers.
macro_rules! table_iter {
    ($(#[$wattr:meta])* pub struct $wrapper:ident =>
     $(#[$battr:meta])* enum $base:ident {
        $($(#[$vattr:meta])* $var:ident($varty:ty),)*
     }) => {
        $(#[$wattr])*
        #[derive(Clone)]
        pub struct $wrapper<'a> {
            iter: $base<'a>,
        }

        impl Iterator for $wrapper<'_> {
            type Item = RowPointer;

            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                self.iter.next()
            }
        }

        impl fmt::Debug for $wrapper<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let iter = self.clone();
                f.debug_list().entries(iter).finish()
            }
        }

        $(#[$battr])*
        #[derive(Clone, derive_more::From)]
        enum $base<'a> {
            $($(#[$vattr])* $var($varty)),*
        }

        impl Iterator for $base<'_> {
            type Item = RowPointer;
            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                match self {
                    $(Self::$var(this) => this.next()),*
                }
            }
        }
    };
}

table_iter! {
    /// An iterator over rows matching a certain [`AlgebraicValue`] on the [`TableIndex`].
    pub struct TableIndexPointIter =>
    /// A point iterator over a [`TypedIndex`], with a specialized key type.
    ///
    /// See module docs for info about specialization.
    enum TypedIndexPointIter {
        NonUnique(SameKeyEntryIter<'a>),
        Unique(UniquePointIter),
    }
}

table_iter! {
    /// An iterator over all rows in a [`TableIndex`].
    pub struct TableIndexIter =>
    /// An iterator over all rows in a [`TypedIndex`].
    ///
    /// See module docs for info about specialization.
    enum TypedIndexIter {
        // All the non-unique btree index iterators.
        BTreeBool(<BTreeIndex<bool> as Index>::Iter<'a>),
        BTreeU8(<BTreeIndex<u8> as Index>::Iter<'a>),
        BTreeSumTag(<BTreeIndex<SumTag> as Index>::Iter<'a>),
        BTreeI8(<BTreeIndex<i8> as Index>::Iter<'a>),
        BTreeU16(<BTreeIndex<u16> as Index>::Iter<'a>),
        BTreeI16(<BTreeIndex<i16> as Index>::Iter<'a>),
        BTreeU32(<BTreeIndex<u32> as Index>::Iter<'a>),
        BTreeI32(<BTreeIndex<i32> as Index>::Iter<'a>),
        BTreeU64(<BTreeIndex<u64> as Index>::Iter<'a>),
        BTreeI64(<BTreeIndex<i64> as Index>::Iter<'a>),
        BTreeU128(<BTreeIndex<u128> as Index>::Iter<'a>),
        BTreeI128(<BTreeIndex<i128> as Index>::Iter<'a>),
        BTreeU256(<BTreeIndex<u256> as Index>::Iter<'a>),
        BTreeI256(<BTreeIndex<i256> as Index>::Iter<'a>),
        BTreeF32(<BTreeIndex<F32> as Index>::Iter<'a>),
        BTreeF64(<BTreeIndex<F64> as Index>::Iter<'a>),
        BTreeString(<BTreeIndex<Box<str>> as Index>::Iter<'a>),
        BTreeAV(<BTreeIndex<AlgebraicValue> as Index>::Iter<'a>),
        BTreeBytesKey8(<BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>> as Index>::Iter<'a>),
        BTreeBytesKey16(<BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>> as Index>::Iter<'a>),
        BTreeBytesKey32(<BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>> as Index>::Iter<'a>),
        BTreeBytesKey64(<BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>> as Index>::Iter<'a>),
        BTreeBytesKey128(<BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>> as Index>::Iter<'a>),

        // All the unique btree index iterators.
        UniqueBTreeBool(<UniqueBTreeIndex<bool> as Index>::Iter<'a>),
        UniqueBTreeU8(<UniqueBTreeIndex<u8> as Index>::Iter<'a>),
        UniqueBTreeSumTag(<UniqueBTreeIndex<SumTag> as Index>::Iter<'a>),
        UniqueBTreeI8(<UniqueBTreeIndex<i8> as Index>::Iter<'a>),
        UniqueBTreeU16(<UniqueBTreeIndex<u16> as Index>::Iter<'a>),
        UniqueBTreeI16(<UniqueBTreeIndex<i16> as Index>::Iter<'a>),
        UniqueBTreeU32(<UniqueBTreeIndex<u32> as Index>::Iter<'a>),
        UniqueBTreeI32(<UniqueBTreeIndex<i32> as Index>::Iter<'a>),
        UniqueBTreeU64(<UniqueBTreeIndex<u64> as Index>::Iter<'a>),
        UniqueBTreeI64(<UniqueBTreeIndex<i64> as Index>::Iter<'a>),
        UniqueBTreeU128(<UniqueBTreeIndex<u128> as Index>::Iter<'a>),
        UniqueBTreeI128(<UniqueBTreeIndex<i128> as Index>::Iter<'a>),
        UniqueBTreeU256(<UniqueBTreeIndex<u256> as Index>::Iter<'a>),
        UniqueBTreeI256(<UniqueBTreeIndex<i256> as Index>::Iter<'a>),
        UniqueBTreeF32(<UniqueBTreeIndex<F32> as Index>::Iter<'a>),
        UniqueBTreeF64(<UniqueBTreeIndex<F64> as Index>::Iter<'a>),
        UniqueBTreeString(<UniqueBTreeIndex<Box<str>> as Index>::Iter<'a>),
        UniqueBTreeAV(<UniqueBTreeIndex<AlgebraicValue> as Index>::Iter<'a>),
        UniqueBTreeBytesKey8(<UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>> as Index>::Iter<'a>),
        UniqueBTreeBytesKey16(<UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>> as Index>::Iter<'a>),
        UniqueBTreeBytesKey32(<UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>> as Index>::Iter<'a>),
        UniqueBTreeBytesKey64(<UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>> as Index>::Iter<'a>),
        UniqueBTreeBytesKey128(<UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>> as Index>::Iter<'a>),

        // All the non-unique hash index iterators.
        HashBool(<HashIndex<bool> as Index>::Iter<'a>),
        HashU8(<HashIndex<u8> as Index>::Iter<'a>),
        HashSumTag(<HashIndex<SumTag> as Index>::Iter<'a>),
        HashI8(<HashIndex<i8> as Index>::Iter<'a>),
        HashU16(<HashIndex<u16> as Index>::Iter<'a>),
        HashI16(<HashIndex<i16> as Index>::Iter<'a>),
        HashU32(<HashIndex<u32> as Index>::Iter<'a>),
        HashI32(<HashIndex<i32> as Index>::Iter<'a>),
        HashU64(<HashIndex<u64> as Index>::Iter<'a>),
        HashI64(<HashIndex<i64> as Index>::Iter<'a>),
        HashU128(<HashIndex<u128> as Index>::Iter<'a>),
        HashI128(<HashIndex<i128> as Index>::Iter<'a>),
        HashU256(<HashIndex<u256> as Index>::Iter<'a>),
        HashI256(<HashIndex<i256> as Index>::Iter<'a>),
        HashF32(<HashIndex<F32> as Index>::Iter<'a>),
        HashF64(<HashIndex<F64> as Index>::Iter<'a>),
        HashString(<HashIndex<Box<str>> as Index>::Iter<'a>),
        HashAV(<HashIndex<AlgebraicValue> as Index>::Iter<'a>),
        HashBytesKey8(<HashIndex<BytesKey<BYTES_KEY_SIZE_8_H>> as Index>::Iter<'a>),
        HashBytesKey24(<HashIndex<BytesKey<BYTES_KEY_SIZE_24_H>> as Index>::Iter<'a>),
        HashBytesKey56(<HashIndex<BytesKey<BYTES_KEY_SIZE_56_H>> as Index>::Iter<'a>),
        HashBytesKey120(<HashIndex<BytesKey<BYTES_KEY_SIZE_120_H>> as Index>::Iter<'a>),

        // All the unique hash index iterators.
        UniqueHashBool(<UniqueHashIndex<bool> as Index>::Iter<'a>),
        UniqueHashU8(<UniqueHashIndex<u8> as Index>::Iter<'a>),
        UniqueHashSumTag(<UniqueHashIndex<SumTag> as Index>::Iter<'a>),
        UniqueHashI8(<UniqueHashIndex<i8> as Index>::Iter<'a>),
        UniqueHashU16(<UniqueHashIndex<u16> as Index>::Iter<'a>),
        UniqueHashI16(<UniqueHashIndex<i16> as Index>::Iter<'a>),
        UniqueHashU32(<UniqueHashIndex<u32> as Index>::Iter<'a>),
        UniqueHashI32(<UniqueHashIndex<i32> as Index>::Iter<'a>),
        UniqueHashU64(<UniqueHashIndex<u64> as Index>::Iter<'a>),
        UniqueHashI64(<UniqueHashIndex<i64> as Index>::Iter<'a>),
        UniqueHashU128(<UniqueHashIndex<u128> as Index>::Iter<'a>),
        UniqueHashI128(<UniqueHashIndex<i128> as Index>::Iter<'a>),
        UniqueHashU256(<UniqueHashIndex<u256> as Index>::Iter<'a>),
        UniqueHashI256(<UniqueHashIndex<i256> as Index>::Iter<'a>),
        UniqueHashF32(<UniqueHashIndex<F32> as Index>::Iter<'a>),
        UniqueHashF64(<UniqueHashIndex<F64> as Index>::Iter<'a>),
        UniqueHashString(<UniqueHashIndex<Box<str>> as Index>::Iter<'a>),
        UniqueHashAV(<UniqueHashIndex<AlgebraicValue> as Index>::Iter<'a>),
        UniqueHashBytesKey8(<UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_8_H>> as Index>::Iter<'a>),
        UniqueHashBytesKey24(<UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_24_H>> as Index>::Iter<'a>),
        UniqueHashBytesKey56(<UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_56_H>> as Index>::Iter<'a>),
        UniqueHashBytesKey120(<UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_120_H>> as Index>::Iter<'a>),

        // All the direct index iterators.
        UniqueDirect(UniqueDirectIndexRangeIter<'a>),
        UniqueDirectU8(UniqueDirectFixedCapIndexRangeIter<'a>),
    }
}

table_iter! {
    /// An iterator over rows matching a range of [`AlgebraicValue`]s on the [`TableIndex`].
    pub struct TableIndexRangeIter =>
    /// A ranged iterator over a [`TypedIndex`], with a specialized key type.
    ///
    /// See module docs for info about specialization.
    enum TypedIndexRangeIter {
        /// The range itself provided was empty.
        RangeEmpty(iter::Empty<RowPointer>),

        // All the non-unique btree index iterators.
        BTreeBool(BTreeIndexRangeIter<'a, bool>),
        BTreeU8(BTreeIndexRangeIter<'a, u8>),
        BTreeSumTag(BTreeIndexRangeIter<'a, SumTag>),
        BTreeI8(BTreeIndexRangeIter<'a, i8>),
        BTreeU16(BTreeIndexRangeIter<'a, u16>),
        BTreeI16(BTreeIndexRangeIter<'a, i16>),
        BTreeU32(BTreeIndexRangeIter<'a, u32>),
        BTreeI32(BTreeIndexRangeIter<'a, i32>),
        BTreeU64(BTreeIndexRangeIter<'a, u64>),
        BTreeI64(BTreeIndexRangeIter<'a, i64>),
        BTreeU128(BTreeIndexRangeIter<'a, u128>),
        BTreeI128(BTreeIndexRangeIter<'a, i128>),
        BTreeU256(BTreeIndexRangeIter<'a, u256>),
        BTreeI256(BTreeIndexRangeIter<'a, i256>),
        BTreeF32(BTreeIndexRangeIter<'a, F32>),
        BTreeF64(BTreeIndexRangeIter<'a, F64>),
        BTreeString(BTreeIndexRangeIter<'a, Box<str>>),
        BTreeAV(BTreeIndexRangeIter<'a, AlgebraicValue>),
        BTreeBytesKey8(BTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>>),
        BTreeBytesKey16(BTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>>),
        BTreeBytesKey32(BTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>>),
        BTreeBytesKey64(BTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>>),
        BTreeBytesKey128(BTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>>),

        // All the unique btree index iterators.
        UniqueBTreeBool(UniqueBTreeIndexRangeIter<'a, bool>),
        UniqueBTreeU8(UniqueBTreeIndexRangeIter<'a, u8>),
        UniqueBTreeSumTag(UniqueBTreeIndexRangeIter<'a, SumTag>),
        UniqueBTreeI8(UniqueBTreeIndexRangeIter<'a, i8>),
        UniqueBTreeU16(UniqueBTreeIndexRangeIter<'a, u16>),
        UniqueBTreeI16(UniqueBTreeIndexRangeIter<'a, i16>),
        UniqueBTreeU32(UniqueBTreeIndexRangeIter<'a, u32>),
        UniqueBTreeI32(UniqueBTreeIndexRangeIter<'a, i32>),
        UniqueBTreeU64(UniqueBTreeIndexRangeIter<'a, u64>),
        UniqueBTreeI64(UniqueBTreeIndexRangeIter<'a, i64>),
        UniqueBTreeU128(UniqueBTreeIndexRangeIter<'a, u128>),
        UniqueBTreeI128(UniqueBTreeIndexRangeIter<'a, i128>),
        UniqueBTreeU256(UniqueBTreeIndexRangeIter<'a, u256>),
        UniqueBTreeI256(UniqueBTreeIndexRangeIter<'a, i256>),
        UniqueBTreeF32(UniqueBTreeIndexRangeIter<'a, F32>),
        UniqueBTreeF64(UniqueBTreeIndexRangeIter<'a, F64>),
        UniqueBTreeString(UniqueBTreeIndexRangeIter<'a, Box<str>>),
        UniqueBTreeAV(UniqueBTreeIndexRangeIter<'a, AlgebraicValue>),
        UniqueBTreeBytesKey8(UniqueBTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>>),
        UniqueBTreeBytesKey16(UniqueBTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>>),
        UniqueBTreeBytesKey32(UniqueBTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>>),
        UniqueBTreeBytesKey64(UniqueBTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>>),
        UniqueBTreeBytesKey128(UniqueBTreeIndexRangeIter<'a, RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>>),

        UniqueDirect(UniqueDirectIndexRangeIter<'a>),
        UniqueDirectU8(UniqueDirectFixedCapIndexRangeIter<'a>),
    }
}

#[derive(Clone, Debug, Eq, derive_more::From)]
enum BowStr<'a> {
    Borrowed(&'a str),
    Owned(Box<str>),
}

impl Deref for BowStr<'_> {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        match *self {
            Self::Borrowed(x) => x,
            Self::Owned(ref x) => x,
        }
    }
}

impl PartialEq for BowStr<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.deref() == other.deref()
    }
}

impl PartialOrd for BowStr<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BowStr<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.deref().cmp(other.deref())
    }
}

impl<'a> BowStr<'a> {
    fn borrow(&'a self) -> &'a str {
        match self {
            Self::Borrowed(x) => x,
            Self::Owned(x) => x,
        }
    }

    fn into_owned(self) -> Box<str> {
        match self {
            Self::Borrowed(x) => x.into(),
            Self::Owned(x) => x,
        }
    }
}

impl<'a> From<&'a Box<str>> for BowStr<'a> {
    fn from(value: &'a Box<str>) -> Self {
        Self::Borrowed(value)
    }
}

#[derive(Clone, Debug, Eq, derive_more::From)]
enum CowAV<'a> {
    Borrowed(&'a AlgebraicValue),
    Owned(AlgebraicValue),
}

impl Deref for CowAV<'_> {
    type Target = AlgebraicValue;

    fn deref(&self) -> &Self::Target {
        match *self {
            Self::Borrowed(x) => x,
            Self::Owned(ref x) => x,
        }
    }
}

impl PartialEq for CowAV<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.deref() == other.deref()
    }
}

impl PartialOrd for CowAV<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CowAV<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.deref().cmp(other.deref())
    }
}

impl<'a> CowAV<'a> {
    fn borrow(&'a self) -> &'a AlgebraicValue {
        match self {
            Self::Borrowed(x) => x,
            Self::Owned(x) => x,
        }
    }

    fn into_owned(self) -> AlgebraicValue {
        match self {
            Self::Borrowed(x) => x.clone(),
            Self::Owned(x) => x,
        }
    }
}

// The various sizes passed to `RangeCompatBytesKey` and `BytesKey`.
// A `B` suffix is for a size used for a btree index
// and an `H` suffix is for a size used for a hash index.
const BYTES_KEY_SIZE_8_B: usize = size_for_btree_bytes_key(8);
const BYTES_KEY_SIZE_8_H: usize = size_for_hash_bytes_key(16);
const _: () = assert!(BYTES_KEY_SIZE_8_B == BYTES_KEY_SIZE_8_H);
const BYTES_KEY_SIZE_16_B: usize = size_for_btree_bytes_key(16);
const BYTES_KEY_SIZE_24_H: usize = size_for_hash_bytes_key(32);
const BYTES_KEY_SIZE_32_B: usize = size_for_btree_bytes_key(32);
const BYTES_KEY_SIZE_56_H: usize = size_for_hash_bytes_key(64);
const BYTES_KEY_SIZE_64_B: usize = size_for_btree_bytes_key(64);
const BYTES_KEY_SIZE_120_H: usize = size_for_hash_bytes_key(128);
const BYTES_KEY_SIZE_128_B: usize = size_for_btree_bytes_key(128);

/// A key into a [`TypedIndex`].
#[derive(Clone, enum_as_inner::EnumAsInner, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum TypedIndexKey<'a> {
    Bool(bool),
    U8(u8),
    SumTag(SumTag),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    U64(u64),
    I64(i64),
    U128(u128),
    I128(i128),
    U256(u256),
    I256(i256),
    F32(F32),
    F64(F64),
    String(BowStr<'a>),
    AV(CowAV<'a>),

    BytesKey8B(RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>),
    BytesKey8H(BytesKey<BYTES_KEY_SIZE_8_H>),
    BytesKey16(RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>),
    BytesKey24(BytesKey<BYTES_KEY_SIZE_24_H>),
    BytesKey32(RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>),
    BytesKey56(BytesKey<BYTES_KEY_SIZE_56_H>),
    BytesKey64(RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>),
    BytesKey120(BytesKey<BYTES_KEY_SIZE_120_H>),
    BytesKey128(RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>),
}

static_assert_size!(TypedIndexKey<'_>, 144);

/// Transposes a `Bound<Result<T, E>>` to a `Result<Bound<T>, E>`.
fn transpose_bound<T, E>(bound: Bound<Result<T, E>>) -> Result<Bound<T>, E> {
    match bound {
        Bound::Unbounded => Ok(Bound::Unbounded),
        Bound::Included(Ok(v)) => Ok(Bound::Included(v)),
        Bound::Excluded(Ok(v)) => Ok(Bound::Excluded(v)),
        Bound::Included(Err(e)) | Bound::Excluded(Err(e)) => Err(e),
    }
}

impl<'a> TypedIndexKey<'a> {
    /// Derives a [`TypedIndexKey`] from an [`AlgebraicValue`]
    /// driven by the kind of [`TypedIndex`] provided in `index`.
    #[inline]
    fn from_algebraic_value(key_type: &AlgebraicType, index: &TypedIndex, value: &'a AlgebraicValue) -> Self {
        use AlgebraicValue::*;
        use TypedIndex::*;
        match (value, index) {
            (Bool(v), BTreeBool(_) | HashBool(_) | UniqueBTreeBool(_) | UniqueHashBool(_)) => Self::Bool(*v),

            (U8(v), BTreeU8(_) | HashU8(_) | UniqueBTreeU8(_) | UniqueHashU8(_) | UniqueDirectU8(_)) => Self::U8(*v),
            (
                U8(v) | Sum(SumValue { tag: v, .. }),
                BTreeSumTag(_) | HashSumTag(_) | UniqueBTreeSumTag(_) | UniqueHashSumTag(_) | UniqueDirectSumTag(_),
            ) => Self::SumTag(SumTag(*v)),

            (U16(v), BTreeU16(_) | HashU16(_) | UniqueBTreeU16(_) | UniqueHashU16(_) | UniqueDirectU16(_)) => {
                Self::U16(*v)
            }
            (U32(v), BTreeU32(_) | HashU32(_) | UniqueBTreeU32(_) | UniqueHashU32(_) | UniqueDirectU32(_)) => {
                Self::U32(*v)
            }
            (U64(v), BTreeU64(_) | HashU64(_) | UniqueBTreeU64(_) | UniqueHashU64(_) | UniqueDirectU64(_)) => {
                Self::U64(*v)
            }
            (U128(v), BTreeU128(_) | HashU128(_) | UniqueBTreeU128(_) | UniqueHashU128(_)) => Self::U128(v.0),
            (U256(v), BTreeU256(_) | HashU256(_) | UniqueBTreeU256(_) | UniqueHashU256(_)) => Self::U256(**v),

            (I8(v), BTreeI8(_) | HashI8(_) | UniqueBTreeI8(_) | UniqueHashI8(_)) => Self::I8(*v),
            (I16(v), BTreeI16(_) | HashI16(_) | UniqueBTreeI16(_) | UniqueHashI16(_)) => Self::I16(*v),
            (I32(v), BTreeI32(_) | HashI32(_) | UniqueBTreeI32(_) | UniqueHashI32(_)) => Self::I32(*v),
            (I64(v), BTreeI64(_) | HashI64(_) | UniqueBTreeI64(_) | UniqueHashI64(_)) => Self::I64(*v),
            (I128(v), BTreeI128(_) | HashI128(_) | UniqueBTreeI128(_) | UniqueHashI128(_)) => Self::I128(v.0),
            (I256(v), BTreeI256(_) | HashI256(_) | UniqueBTreeI256(_) | UniqueHashI256(_)) => Self::I256(**v),

            (F32(v), BTreeF32(_) | HashF32(_) | UniqueBTreeF32(_) | UniqueHashF32(_)) => Self::F32(*v),
            (F64(v), BTreeF64(_) | HashF64(_) | UniqueBTreeF64(_) | UniqueHashF64(_)) => Self::F64(*v),

            (String(v), BTreeString(_) | HashString(_) | UniqueBTreeString(_) | UniqueHashString(_)) => {
                Self::String(v.into())
            }

            (av, BTreeAV(_) | HashAV(_) | UniqueBTreeAV(_) | UniqueHashAV(_)) => Self::AV(CowAV::Borrowed(av)),

            (av, BTreeBytesKey8(_) | UniqueBTreeBytesKey8(_)) => {
                Self::BytesKey8B(RangeCompatBytesKey::from_algebraic_value(av, key_type))
            }
            (av, BTreeBytesKey16(_) | UniqueBTreeBytesKey16(_)) => {
                Self::BytesKey16(RangeCompatBytesKey::from_algebraic_value(av, key_type))
            }
            (av, BTreeBytesKey32(_) | UniqueBTreeBytesKey32(_)) => {
                Self::BytesKey32(RangeCompatBytesKey::from_algebraic_value(av, key_type))
            }
            (av, BTreeBytesKey64(_) | UniqueBTreeBytesKey64(_)) => {
                Self::BytesKey64(RangeCompatBytesKey::from_algebraic_value(av, key_type))
            }
            (av, BTreeBytesKey128(_) | UniqueBTreeBytesKey128(_)) => {
                Self::BytesKey128(RangeCompatBytesKey::from_algebraic_value(av, key_type))
            }

            (av, HashBytesKey8(_) | UniqueHashBytesKey8(_)) => Self::BytesKey8H(BytesKey::from_algebraic_value(av)),
            (av, HashBytesKey24(_) | UniqueHashBytesKey24(_)) => Self::BytesKey24(BytesKey::from_algebraic_value(av)),
            (av, HashBytesKey56(_) | UniqueHashBytesKey56(_)) => Self::BytesKey56(BytesKey::from_algebraic_value(av)),
            (av, HashBytesKey120(_) | UniqueHashBytesKey120(_)) => {
                Self::BytesKey120(BytesKey::from_algebraic_value(av))
            }

            _ => panic!("value {value:?} is not compatible with index {index:?}"),
        }
    }

    /// Derives a [`TypedIndexKey`] from BSATN-encoded `bytes`,
    /// driven by the kind of [`TypedIndex`] provided in `index`.
    #[inline]
    fn from_bsatn(index: &TypedIndex, ty: &AlgebraicType, mut bytes: &'a [u8]) -> DecodeResult<Self> {
        let reader = &mut bytes;

        use TypedIndex::*;
        match index {
            BTreeBool(_) | HashBool(_) | UniqueBTreeBool(_) | UniqueHashBool(_) => from_reader(reader).map(Self::Bool),

            BTreeU8(_) | HashU8(_) | UniqueBTreeU8(_) | UniqueHashU8(_) | UniqueDirectU8(_) => {
                from_reader(reader).map(Self::U8)
            }
            BTreeSumTag(_) | HashSumTag(_) | UniqueBTreeSumTag(_) | UniqueHashSumTag(_) | UniqueDirectSumTag(_) => {
                from_reader(reader).map(Self::SumTag)
            }
            BTreeU16(_) | HashU16(_) | UniqueBTreeU16(_) | UniqueHashU16(_) | UniqueDirectU16(_) => {
                from_reader(reader).map(Self::U16)
            }
            BTreeU32(_) | HashU32(_) | UniqueBTreeU32(_) | UniqueHashU32(_) | UniqueDirectU32(_) => {
                from_reader(reader).map(Self::U32)
            }
            BTreeU64(_) | HashU64(_) | UniqueBTreeU64(_) | UniqueHashU64(_) | UniqueDirectU64(_) => {
                from_reader(reader).map(Self::U64)
            }
            BTreeU128(_) | HashU128(_) | UniqueBTreeU128(_) | UniqueHashU128(_) => from_reader(reader).map(Self::U128),
            BTreeU256(_) | HashU256(_) | UniqueBTreeU256(_) | UniqueHashU256(_) => from_reader(reader).map(Self::U256),

            BTreeI8(_) | HashI8(_) | UniqueBTreeI8(_) | UniqueHashI8(_) => from_reader(reader).map(Self::I8),
            BTreeI16(_) | HashI16(_) | UniqueBTreeI16(_) | UniqueHashI16(_) => from_reader(reader).map(Self::I16),
            BTreeI32(_) | HashI32(_) | UniqueBTreeI32(_) | UniqueHashI32(_) => from_reader(reader).map(Self::I32),
            BTreeI64(_) | HashI64(_) | UniqueBTreeI64(_) | UniqueHashI64(_) => from_reader(reader).map(Self::I64),
            BTreeI128(_) | HashI128(_) | UniqueBTreeI128(_) | UniqueHashI128(_) => from_reader(reader).map(Self::I128),
            BTreeI256(_) | HashI256(_) | UniqueBTreeI256(_) | UniqueHashI256(_) => from_reader(reader).map(Self::I256),

            BTreeF32(_) | HashF32(_) | UniqueBTreeF32(_) | UniqueHashF32(_) => from_reader(reader).map(Self::F32),
            BTreeF64(_) | HashF64(_) | UniqueBTreeF64(_) | UniqueHashF64(_) => from_reader(reader).map(Self::F64),

            BTreeString(_) | HashString(_) | UniqueBTreeString(_) | UniqueHashString(_) => {
                from_reader(reader).map(BowStr::Borrowed).map(Self::String)
            }

            BTreeAV(_) | HashAV(_) | UniqueBTreeAV(_) | UniqueHashAV(_) => {
                AlgebraicValue::decode(ty, reader).map(CowAV::Owned).map(Self::AV)
            }

            BTreeBytesKey8(_) | UniqueBTreeBytesKey8(_) => {
                RangeCompatBytesKey::from_bsatn(ty, bytes).map(Self::BytesKey8B)
            }
            BTreeBytesKey16(_) | UniqueBTreeBytesKey16(_) => {
                RangeCompatBytesKey::from_bsatn(ty, bytes).map(Self::BytesKey16)
            }
            BTreeBytesKey32(_) | UniqueBTreeBytesKey32(_) => {
                RangeCompatBytesKey::from_bsatn(ty, bytes).map(Self::BytesKey32)
            }
            BTreeBytesKey64(_) | UniqueBTreeBytesKey64(_) => {
                RangeCompatBytesKey::from_bsatn(ty, bytes).map(Self::BytesKey64)
            }
            BTreeBytesKey128(_) | UniqueBTreeBytesKey128(_) => {
                RangeCompatBytesKey::from_bsatn(ty, bytes).map(Self::BytesKey128)
            }
            HashBytesKey8(_) | UniqueHashBytesKey8(_) => BytesKey::from_bsatn(ty, bytes).map(Self::BytesKey8H),
            HashBytesKey24(_) | UniqueHashBytesKey24(_) => BytesKey::from_bsatn(ty, bytes).map(Self::BytesKey24),
            HashBytesKey56(_) | UniqueHashBytesKey56(_) => BytesKey::from_bsatn(ty, bytes).map(Self::BytesKey56),
            HashBytesKey120(_) | UniqueHashBytesKey120(_) => BytesKey::from_bsatn(ty, bytes).map(Self::BytesKey120),
        }
    }

    /// Derives a [`TypedIndexKey`] from a [`RowRef`]
    /// and a [`ColList`] that describes what columns are indexed by `index`.
    ///
    /// Assumes that `row_ref` projected to `cols`
    /// has the same type as the keys of `index`.
    ///
    /// # Safety
    ///
    /// 1. Caller promises that `cols` matches what was given at construction (`TableIndex::new`).
    /// 2. Caller promises that the projection of `row_ref`'s type's equals the index's key type.
    #[inline]
    unsafe fn from_row_ref(key_type: &AlgebraicType, index: &TypedIndex, cols: &ColList, row_ref: &RowRef<'_>) -> Self {
        fn proj<T: ReadColumn>(cols: &ColList, row_ref: &RowRef<'_>) -> T {
            // Extract the column.
            let col_pos = cols.as_singleton();
            // SAFETY: Caller promised that `cols` matches what was given at construction (`Self::new`).
            // In the case of `.clone_structure()`, the structure is preserved,
            // so the promise is also preserved.
            // This entails, that because we reached here, that `cols` is singleton.
            let col_pos = unsafe { col_pos.unwrap_unchecked() }.idx();

            // Extract the layout of the column.
            let col_layouts = &row_ref.row_layout().product().elements;
            // SAFETY:
            // - Caller promised that projecting the `row_ref`'s type/layout to `self.indexed_columns`
            //   gives us the index's key type.
            //   This entails that each `ColId` in `self.indexed_columns`
            //   must be in-bounds of `row_ref`'s layout.
            let col_layout = unsafe { col_layouts.get_unchecked(col_pos) };

            // Read the column in `row_ref`.
            // SAFETY:
            // - `col_layout` was just derived from the row layout.
            // - Caller promised that the type-projection of the row type/layout
            //   equals the index's key type.
            //   We've reached here, so the index's key type is compatible with `T`.
            // - `self` is a valid row so offsetting to `col_layout` is valid.
            unsafe { T::unchecked_read_column(row_ref, col_layout) }
        }

        use TypedIndex::*;
        match index {
            BTreeBool(_) | HashBool(_) | UniqueBTreeBool(_) | UniqueHashBool(_) => Self::Bool(proj(cols, row_ref)),

            BTreeU8(_) | HashU8(_) | UniqueBTreeU8(_) | UniqueHashU8(_) | UniqueDirectU8(_) => {
                Self::U8(proj(cols, row_ref))
            }
            BTreeSumTag(_) | HashSumTag(_) | UniqueBTreeSumTag(_) | UniqueHashSumTag(_) | UniqueDirectSumTag(_) => {
                Self::SumTag(proj(cols, row_ref))
            }
            BTreeU16(_) | HashU16(_) | UniqueBTreeU16(_) | UniqueHashU16(_) | UniqueDirectU16(_) => {
                Self::U16(proj(cols, row_ref))
            }
            BTreeU32(_) | HashU32(_) | UniqueBTreeU32(_) | UniqueHashU32(_) | UniqueDirectU32(_) => {
                Self::U32(proj(cols, row_ref))
            }
            BTreeU64(_) | HashU64(_) | UniqueBTreeU64(_) | UniqueHashU64(_) | UniqueDirectU64(_) => {
                Self::U64(proj(cols, row_ref))
            }
            BTreeU128(_) | HashU128(_) | UniqueBTreeU128(_) | UniqueHashU128(_) => Self::U128(proj(cols, row_ref)),
            BTreeU256(_) | HashU256(_) | UniqueBTreeU256(_) | UniqueHashU256(_) => Self::U256(proj(cols, row_ref)),

            BTreeI8(_) | HashI8(_) | UniqueBTreeI8(_) | UniqueHashI8(_) => Self::I8(proj(cols, row_ref)),
            BTreeI16(_) | HashI16(_) | UniqueBTreeI16(_) | UniqueHashI16(_) => Self::I16(proj(cols, row_ref)),
            BTreeI32(_) | HashI32(_) | UniqueBTreeI32(_) | UniqueHashI32(_) => Self::I32(proj(cols, row_ref)),
            BTreeI64(_) | HashI64(_) | UniqueBTreeI64(_) | UniqueHashI64(_) => Self::I64(proj(cols, row_ref)),
            BTreeI128(_) | HashI128(_) | UniqueBTreeI128(_) | UniqueHashI128(_) => Self::I128(proj(cols, row_ref)),
            BTreeI256(_) | HashI256(_) | UniqueBTreeI256(_) | UniqueHashI256(_) => Self::I256(proj(cols, row_ref)),

            BTreeF32(_) | HashF32(_) | UniqueBTreeF32(_) | UniqueHashF32(_) => Self::F32(proj(cols, row_ref)),
            BTreeF64(_) | HashF64(_) | UniqueBTreeF64(_) | UniqueHashF64(_) => Self::F64(proj(cols, row_ref)),

            BTreeString(_) | HashString(_) | UniqueBTreeString(_) | UniqueHashString(_) => {
                Self::String(BowStr::Owned(proj(cols, row_ref)))
            }

            BTreeAV(_) | HashAV(_) | UniqueBTreeAV(_) | UniqueHashAV(_) => {
                // SAFETY: Caller promised that any `col` in `cols` is in-bounds of `row_ref`'s layout.
                let val = unsafe { row_ref.project_unchecked(cols) };
                Self::AV(CowAV::Owned(val))
            }

            // SAFETY:
            // 1. Caller promised that `cols` matches what was given at construction (`Self::new`).
            //   In the case of `.clone_structure()`, the structure is preserved,
            //   so the promise is also preserved.
            //   This entails, that because we reached here, that `cols` is singleton.
            // 2. Caller promised that projecting the `row_ref`'s type/layout to `self.indexed_columns`
            //   gives us the index's key type.
            //   This entails that each `ColId` in `self.indexed_columns`,
            //   and by 1. also `cols`,
            //   must be in-bounds of `row_ref`'s layout.
            BTreeBytesKey8(_) | UniqueBTreeBytesKey8(_) => {
                Self::BytesKey8B(unsafe { RangeCompatBytesKey::from_row_ref(cols, row_ref, key_type) })
            }
            BTreeBytesKey16(_) | UniqueBTreeBytesKey16(_) => {
                Self::BytesKey16(unsafe { RangeCompatBytesKey::from_row_ref(cols, row_ref, key_type) })
            }
            BTreeBytesKey32(_) | UniqueBTreeBytesKey32(_) => {
                Self::BytesKey32(unsafe { RangeCompatBytesKey::from_row_ref(cols, row_ref, key_type) })
            }
            BTreeBytesKey64(_) | UniqueBTreeBytesKey64(_) => {
                Self::BytesKey64(unsafe { RangeCompatBytesKey::from_row_ref(cols, row_ref, key_type) })
            }
            BTreeBytesKey128(_) | UniqueBTreeBytesKey128(_) => {
                Self::BytesKey128(unsafe { RangeCompatBytesKey::from_row_ref(cols, row_ref, key_type) })
            }
            HashBytesKey8(_) | UniqueHashBytesKey8(_) => {
                Self::BytesKey8H(unsafe { BytesKey::from_row_ref(cols, row_ref) })
            }
            HashBytesKey24(_) | UniqueHashBytesKey24(_) => {
                Self::BytesKey24(unsafe { BytesKey::from_row_ref(cols, row_ref) })
            }
            HashBytesKey56(_) | UniqueHashBytesKey56(_) => {
                Self::BytesKey56(unsafe { BytesKey::from_row_ref(cols, row_ref) })
            }
            HashBytesKey120(_) | UniqueHashBytesKey120(_) => {
                Self::BytesKey120(unsafe { BytesKey::from_row_ref(cols, row_ref) })
            }
        }
    }

    /// Returns a borrowed version of the key.
    #[inline]
    fn borrowed(&self) -> TypedIndexKey<'_> {
        match self {
            Self::Bool(x) => TypedIndexKey::Bool(*x),
            Self::U8(x) => TypedIndexKey::U8(*x),
            Self::SumTag(x) => TypedIndexKey::SumTag(*x),
            Self::I8(x) => TypedIndexKey::I8(*x),
            Self::U16(x) => TypedIndexKey::U16(*x),
            Self::I16(x) => TypedIndexKey::I16(*x),
            Self::U32(x) => TypedIndexKey::U32(*x),
            Self::I32(x) => TypedIndexKey::I32(*x),
            Self::U64(x) => TypedIndexKey::U64(*x),
            Self::I64(x) => TypedIndexKey::I64(*x),
            Self::U128(x) => TypedIndexKey::U128(*x),
            Self::I128(x) => TypedIndexKey::I128(*x),
            Self::U256(x) => TypedIndexKey::U256(*x),
            Self::I256(x) => TypedIndexKey::I256(*x),
            Self::F32(x) => TypedIndexKey::F32(*x),
            Self::F64(x) => TypedIndexKey::F64(*x),
            Self::String(x) => TypedIndexKey::String(x.borrow().into()),
            Self::AV(x) => TypedIndexKey::AV(x.borrow().into()),
            Self::BytesKey8B(x) => TypedIndexKey::BytesKey8B(*x),
            Self::BytesKey8H(x) => TypedIndexKey::BytesKey8H(*x),
            Self::BytesKey16(x) => TypedIndexKey::BytesKey16(*x),
            Self::BytesKey24(x) => TypedIndexKey::BytesKey24(*x),
            Self::BytesKey32(x) => TypedIndexKey::BytesKey32(*x),
            Self::BytesKey56(x) => TypedIndexKey::BytesKey56(*x),
            Self::BytesKey64(x) => TypedIndexKey::BytesKey64(*x),
            Self::BytesKey120(x) => TypedIndexKey::BytesKey120(*x),
            Self::BytesKey128(x) => TypedIndexKey::BytesKey128(*x),
        }
    }

    /// Converts the key into an [`AlgebraicValue`].
    fn into_algebraic_value(self, key_type: &AlgebraicType) -> AlgebraicValue {
        match self {
            Self::Bool(x) => x.into(),
            Self::U8(x) => x.into(),
            Self::SumTag(x) => x.into(),
            Self::I8(x) => x.into(),
            Self::U16(x) => x.into(),
            Self::I16(x) => x.into(),
            Self::U32(x) => x.into(),
            Self::I32(x) => x.into(),
            Self::U64(x) => x.into(),
            Self::I64(x) => x.into(),
            Self::U128(x) => x.into(),
            Self::I128(x) => x.into(),
            Self::U256(x) => x.into(),
            Self::I256(x) => x.into(),
            Self::F32(x) => x.into(),
            Self::F64(x) => x.into(),
            Self::String(x) => x.into_owned().into(),
            Self::AV(x) => x.into_owned(),
            Self::BytesKey8B(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey8H(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey16(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey24(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey32(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey56(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey64(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey120(x) => x.decode_algebraic_value(key_type),
            Self::BytesKey128(x) => x.decode_algebraic_value(key_type),
        }
    }
}

const WRONG_TYPE: &str = "key does not conform to key type of index";

/// An index from a key type determined at runtime to `RowPointer`(s).
///
/// See module docs for info about specialization.
#[derive(Debug, PartialEq, Eq, derive_more::From)]
enum TypedIndex {
    // All the non-unique btree index types.
    BTreeBool(BTreeIndex<bool>),
    BTreeU8(BTreeIndex<u8>),
    BTreeSumTag(BTreeIndex<SumTag>),
    BTreeI8(BTreeIndex<i8>),
    BTreeU16(BTreeIndex<u16>),
    BTreeI16(BTreeIndex<i16>),
    BTreeU32(BTreeIndex<u32>),
    BTreeI32(BTreeIndex<i32>),
    BTreeU64(BTreeIndex<u64>),
    BTreeI64(BTreeIndex<i64>),
    BTreeU128(BTreeIndex<u128>),
    BTreeI128(BTreeIndex<i128>),
    BTreeU256(BTreeIndex<u256>),
    BTreeI256(BTreeIndex<i256>),
    BTreeF32(BTreeIndex<F32>),
    BTreeF64(BTreeIndex<F64>),
    // TODO(perf, centril): consider `UmbraString` or some "German string".
    BTreeString(BTreeIndex<Box<str>>),
    BTreeAV(BTreeIndex<AlgebraicValue>),
    BTreeBytesKey8(BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>>),
    BTreeBytesKey16(BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>>),
    BTreeBytesKey32(BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>>),
    BTreeBytesKey64(BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>>),
    BTreeBytesKey128(BTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>>),

    // All the non-unique hash index types.
    HashBool(HashIndex<bool>),
    HashU8(HashIndex<u8>),
    HashSumTag(HashIndex<SumTag>),
    HashI8(HashIndex<i8>),
    HashU16(HashIndex<u16>),
    HashI16(HashIndex<i16>),
    HashU32(HashIndex<u32>),
    HashI32(HashIndex<i32>),
    HashU64(HashIndex<u64>),
    HashI64(HashIndex<i64>),
    HashU128(HashIndex<u128>),
    HashI128(HashIndex<i128>),
    HashU256(HashIndex<u256>),
    HashI256(HashIndex<i256>),
    HashF32(HashIndex<F32>),
    HashF64(HashIndex<F64>),
    // TODO(perf, centril): consider `UmbraString` or some "German string".
    HashString(HashIndex<Box<str>>),
    HashAV(HashIndex<AlgebraicValue>),
    HashBytesKey8(HashIndex<BytesKey<BYTES_KEY_SIZE_8_H>>),
    HashBytesKey24(HashIndex<BytesKey<BYTES_KEY_SIZE_24_H>>),
    HashBytesKey56(HashIndex<BytesKey<BYTES_KEY_SIZE_56_H>>),
    HashBytesKey120(HashIndex<BytesKey<BYTES_KEY_SIZE_120_H>>),

    // All the unique btree index types.
    UniqueBTreeBool(UniqueBTreeIndex<bool>),
    UniqueBTreeU8(UniqueBTreeIndex<u8>),
    UniqueBTreeSumTag(UniqueBTreeIndex<SumTag>),
    UniqueBTreeI8(UniqueBTreeIndex<i8>),
    UniqueBTreeU16(UniqueBTreeIndex<u16>),
    UniqueBTreeI16(UniqueBTreeIndex<i16>),
    UniqueBTreeU32(UniqueBTreeIndex<u32>),
    UniqueBTreeI32(UniqueBTreeIndex<i32>),
    UniqueBTreeU64(UniqueBTreeIndex<u64>),
    UniqueBTreeI64(UniqueBTreeIndex<i64>),
    UniqueBTreeU128(UniqueBTreeIndex<u128>),
    UniqueBTreeI128(UniqueBTreeIndex<i128>),
    UniqueBTreeU256(UniqueBTreeIndex<u256>),
    UniqueBTreeI256(UniqueBTreeIndex<i256>),
    UniqueBTreeF32(UniqueBTreeIndex<F32>),
    UniqueBTreeF64(UniqueBTreeIndex<F64>),
    // TODO(perf, centril): consider `UmbraString` or some "German string".
    UniqueBTreeString(UniqueBTreeIndex<Box<str>>),
    UniqueBTreeAV(UniqueBTreeIndex<AlgebraicValue>),
    UniqueBTreeBytesKey8(UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>>),
    UniqueBTreeBytesKey16(UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>>),
    UniqueBTreeBytesKey32(UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>>),
    UniqueBTreeBytesKey64(UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>>),
    UniqueBTreeBytesKey128(UniqueBTreeIndex<RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>>),

    // All the unique hash index types.
    UniqueHashBool(UniqueHashIndex<bool>),
    UniqueHashU8(UniqueHashIndex<u8>),
    UniqueHashSumTag(UniqueHashIndex<SumTag>),
    UniqueHashI8(UniqueHashIndex<i8>),
    UniqueHashU16(UniqueHashIndex<u16>),
    UniqueHashI16(UniqueHashIndex<i16>),
    UniqueHashU32(UniqueHashIndex<u32>),
    UniqueHashI32(UniqueHashIndex<i32>),
    UniqueHashU64(UniqueHashIndex<u64>),
    UniqueHashI64(UniqueHashIndex<i64>),
    UniqueHashU128(UniqueHashIndex<u128>),
    UniqueHashI128(UniqueHashIndex<i128>),
    UniqueHashU256(UniqueHashIndex<u256>),
    UniqueHashI256(UniqueHashIndex<i256>),
    UniqueHashF32(UniqueHashIndex<F32>),
    UniqueHashF64(UniqueHashIndex<F64>),
    // TODO(perf, centril): consider `UmbraString` or some "German string".
    UniqueHashString(UniqueHashIndex<Box<str>>),
    UniqueHashAV(UniqueHashIndex<AlgebraicValue>),
    UniqueHashBytesKey8(UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_8_H>>),
    UniqueHashBytesKey24(UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_24_H>>),
    UniqueHashBytesKey56(UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_56_H>>),
    UniqueHashBytesKey120(UniqueHashIndex<BytesKey<BYTES_KEY_SIZE_120_H>>),

    // All the unique direct index types.
    UniqueDirectU8(UniqueDirectIndex<u8>),
    UniqueDirectSumTag(UniqueDirectFixedCapIndex<SumTag>),
    UniqueDirectU16(UniqueDirectIndex<u16>),
    UniqueDirectU32(UniqueDirectIndex<u32>),
    UniqueDirectU64(UniqueDirectIndex<u64>),
}

static_assert_size!(TypedIndex, 64);

macro_rules! same_for_all_types {
    ($scrutinee:expr, $this:ident => $body:expr) => {
        match $scrutinee {
            Self::BTreeBool($this) => $body,
            Self::BTreeU8($this) => $body,
            Self::BTreeSumTag($this) => $body,
            Self::BTreeI8($this) => $body,
            Self::BTreeU16($this) => $body,
            Self::BTreeI16($this) => $body,
            Self::BTreeU32($this) => $body,
            Self::BTreeI32($this) => $body,
            Self::BTreeU64($this) => $body,
            Self::BTreeI64($this) => $body,
            Self::BTreeU128($this) => $body,
            Self::BTreeI128($this) => $body,
            Self::BTreeU256($this) => $body,
            Self::BTreeI256($this) => $body,
            Self::BTreeF32($this) => $body,
            Self::BTreeF64($this) => $body,
            Self::BTreeString($this) => $body,
            Self::BTreeAV($this) => $body,
            Self::BTreeBytesKey8($this) => $body,
            Self::BTreeBytesKey16($this) => $body,
            Self::BTreeBytesKey32($this) => $body,
            Self::BTreeBytesKey64($this) => $body,
            Self::BTreeBytesKey128($this) => $body,

            Self::HashBool($this) => $body,
            Self::HashU8($this) => $body,
            Self::HashSumTag($this) => $body,
            Self::HashI8($this) => $body,
            Self::HashU16($this) => $body,
            Self::HashI16($this) => $body,
            Self::HashU32($this) => $body,
            Self::HashI32($this) => $body,
            Self::HashU64($this) => $body,
            Self::HashI64($this) => $body,
            Self::HashU128($this) => $body,
            Self::HashI128($this) => $body,
            Self::HashU256($this) => $body,
            Self::HashI256($this) => $body,
            Self::HashF32($this) => $body,
            Self::HashF64($this) => $body,
            Self::HashString($this) => $body,
            Self::HashAV($this) => $body,
            Self::HashBytesKey8($this) => $body,
            Self::HashBytesKey24($this) => $body,
            Self::HashBytesKey56($this) => $body,
            Self::HashBytesKey120($this) => $body,

            Self::UniqueBTreeBool($this) => $body,
            Self::UniqueBTreeU8($this) => $body,
            Self::UniqueBTreeSumTag($this) => $body,
            Self::UniqueBTreeI8($this) => $body,
            Self::UniqueBTreeU16($this) => $body,
            Self::UniqueBTreeI16($this) => $body,
            Self::UniqueBTreeU32($this) => $body,
            Self::UniqueBTreeI32($this) => $body,
            Self::UniqueBTreeU64($this) => $body,
            Self::UniqueBTreeI64($this) => $body,
            Self::UniqueBTreeU128($this) => $body,
            Self::UniqueBTreeI128($this) => $body,
            Self::UniqueBTreeU256($this) => $body,
            Self::UniqueBTreeI256($this) => $body,
            Self::UniqueBTreeF32($this) => $body,
            Self::UniqueBTreeF64($this) => $body,
            Self::UniqueBTreeString($this) => $body,
            Self::UniqueBTreeAV($this) => $body,
            Self::UniqueBTreeBytesKey8($this) => $body,
            Self::UniqueBTreeBytesKey16($this) => $body,
            Self::UniqueBTreeBytesKey32($this) => $body,
            Self::UniqueBTreeBytesKey64($this) => $body,
            Self::UniqueBTreeBytesKey128($this) => $body,

            Self::UniqueHashBool($this) => $body,
            Self::UniqueHashU8($this) => $body,
            Self::UniqueHashSumTag($this) => $body,
            Self::UniqueHashI8($this) => $body,
            Self::UniqueHashU16($this) => $body,
            Self::UniqueHashI16($this) => $body,
            Self::UniqueHashU32($this) => $body,
            Self::UniqueHashI32($this) => $body,
            Self::UniqueHashU64($this) => $body,
            Self::UniqueHashI64($this) => $body,
            Self::UniqueHashU128($this) => $body,
            Self::UniqueHashI128($this) => $body,
            Self::UniqueHashU256($this) => $body,
            Self::UniqueHashI256($this) => $body,
            Self::UniqueHashF32($this) => $body,
            Self::UniqueHashF64($this) => $body,
            Self::UniqueHashString($this) => $body,
            Self::UniqueHashAV($this) => $body,
            Self::UniqueHashBytesKey8($this) => $body,
            Self::UniqueHashBytesKey24($this) => $body,
            Self::UniqueHashBytesKey56($this) => $body,
            Self::UniqueHashBytesKey120($this) => $body,

            Self::UniqueDirectSumTag($this) => $body,
            Self::UniqueDirectU8($this) => $body,
            Self::UniqueDirectU16($this) => $body,
            Self::UniqueDirectU32($this) => $body,
            Self::UniqueDirectU64($this) => $body,
        }
    };
}

/// Defines `try_make_unique`, `into_non_unique`, and `iter_duplicates`
/// for all non-unique ↔ unique variant pairs on `TypedIndex`.
macro_rules! define_uniqueness_conversions {
    (
        btree {
            $($bt_non:ident <=> $bt_uni:ident : $bt_conv:expr),* $(,)?
        }
        hash {
            $($h_non:ident <=> $h_uni:ident : $h_conv:expr),* $(,)?
        }
    ) => {
        /// Consuming: try to convert a non-unique index to unique.
        /// Returns the original on error.
        fn try_make_unique(self) -> Result<Self, (Self, RowPointer)> {
            match self {
                $(Self::$bt_non(mm) => mm.check_and_into_unique()
                    .map(|m| Self::$bt_uni(UniqueBTreeIndex::from_non_unique(m)))
                    .map_err(|(mm, p)| (Self::$bt_non(mm), p)),)*
                $(Self::$h_non(hi) => hi.check_and_into_unique()
                    .map(|m| Self::$h_uni(UniqueHashIndex::from_non_unique(m)))
                    .map_err(|(hi, p)| (Self::$h_non(hi), p)),)*
                other => Ok(other),
            }
        }

        /// Consuming: convert a unique index back to non-unique.
        /// Non-unique and direct indices are returned as-is.
        fn into_non_unique(self) -> Self {
            match self {
                $(Self::$bt_uni(um) => Self::$bt_non(um.into_non_unique()),)*
                $(Self::$h_uni(uh) => Self::$h_non(uh.into_non_unique()),)*
                other => other,
            }
        }

        /// Returns all duplicate keys (count > 1) in this non-unique index,
        /// with keys converted to [`AlgebraicValue`] via `key_type`.
        /// Returns an empty vec for unique indices.
        fn iter_duplicates(&self, key_type: &AlgebraicType) -> Vec<(AlgebraicValue, usize)> {
            match self {
                $(Self::$bt_non(mm) => mm.iter_duplicates()
                    .map(|(k, c)| ($bt_conv(k, key_type), c))
                    .collect(),)*
                $(Self::$h_non(hi) => hi.iter_duplicates()
                    .map(|(k, c)| ($h_conv(k, key_type), c))
                    .collect(),)*
                _ => Vec::new(),
            }
        }
    };
}

impl MemoryUsage for TypedIndex {
    fn heap_usage(&self) -> usize {
        same_for_all_types!(self, this => this.heap_usage())
    }
}

#[derive(Debug, PartialEq, derive_more::From)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub enum IndexKind {
    BTree,
    Hash,
    Direct,
}

impl IndexKind {
    pub(crate) fn from_algo(algo: &IndexAlgorithm) -> Self {
        match algo {
            IndexAlgorithm::BTree(_) => Self::BTree,
            IndexAlgorithm::Hash(_) => Self::Hash,
            IndexAlgorithm::Direct(_) => Self::Direct,
            // This is due to `#[non_exhaustive]`.
            _ => unreachable!(),
        }
    }
}

impl TypedIndex {
    /// Returns a new index with keys being of `key_type` and the index possibly `is_unique`.
    fn new(key_type: &AlgebraicType, kind: IndexKind, is_unique: bool) -> Self {
        match kind {
            IndexKind::BTree => Self::new_btree_index(key_type, is_unique),
            IndexKind::Hash => Self::new_hash_index(key_type, is_unique),
            IndexKind::Direct => Self::new_direct_index(key_type, is_unique)
                .unwrap_or_else(|| Self::new_btree_index(key_type, is_unique)),
        }
    }

    /// Returns a new direct index with key being of `key_type`.
    ///
    /// If the parameters passed are not compatible with a direct index,
    /// `None` is returned.
    fn new_direct_index(key_type: &AlgebraicType, is_unique: bool) -> Option<Self> {
        if !is_unique {
            return None;
        }

        use TypedIndex::*;
        Some(match key_type {
            AlgebraicType::U8 => UniqueDirectU8(<_>::default()),
            AlgebraicType::U16 => UniqueDirectU16(<_>::default()),
            AlgebraicType::U32 => UniqueDirectU32(<_>::default()),
            AlgebraicType::U64 => UniqueDirectU64(<_>::default()),
            // For a plain enum, use `u8` as the native type.
            AlgebraicType::Sum(sum) if sum.is_simple_enum() => {
                UniqueDirectSumTag(UniqueDirectFixedCapIndex::new(sum.variants.len()))
            }
            _ => return None,
        })
    }

    /// Returns a new btree index with key being of `key_type`.
    fn new_btree_index(key_type: &AlgebraicType, is_unique: bool) -> Self {
        use TypedIndex::*;

        // If the index is on a single column of a primitive type, string, or plain enum,
        // use a homogeneous map with a native key type.
        if is_unique {
            match key_type {
                AlgebraicType::Bool => UniqueBTreeBool(<_>::default()),
                AlgebraicType::I8 => UniqueBTreeI8(<_>::default()),
                AlgebraicType::U8 => UniqueBTreeU8(<_>::default()),
                AlgebraicType::I16 => UniqueBTreeI16(<_>::default()),
                AlgebraicType::U16 => UniqueBTreeU16(<_>::default()),
                AlgebraicType::I32 => UniqueBTreeI32(<_>::default()),
                AlgebraicType::U32 => UniqueBTreeU32(<_>::default()),
                AlgebraicType::I64 => UniqueBTreeI64(<_>::default()),
                AlgebraicType::U64 => UniqueBTreeU64(<_>::default()),
                AlgebraicType::I128 => UniqueBTreeI128(<_>::default()),
                AlgebraicType::U128 => UniqueBTreeU128(<_>::default()),
                AlgebraicType::I256 => UniqueBTreeI256(<_>::default()),
                AlgebraicType::U256 => UniqueBTreeU256(<_>::default()),
                AlgebraicType::F32 => UniqueBTreeF32(<_>::default()),
                AlgebraicType::F64 => UniqueBTreeF64(<_>::default()),
                AlgebraicType::String => UniqueBTreeString(<_>::default()),
                // For a plain enum, use `u8` as the native type.
                // We use a direct index here
                AlgebraicType::Sum(sum) if sum.is_simple_enum() => UniqueBTreeSumTag(<_>::default()),

                ty => match required_bytes_key_size(ty, true) {
                    Some(..=BYTES_KEY_SIZE_8_B) => UniqueBTreeBytesKey8(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_16_B) => UniqueBTreeBytesKey16(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_32_B) => UniqueBTreeBytesKey32(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_64_B) => UniqueBTreeBytesKey64(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_128_B) => UniqueBTreeBytesKey128(<_>::default()),
                    // The key type cannot use the fixed byte key optimization,
                    // so use a map keyed on `AlgebraicValue`.
                    Some(_) | None => UniqueBTreeAV(<_>::default()),
                },
            }
        } else {
            match key_type {
                AlgebraicType::Bool => BTreeBool(<_>::default()),
                AlgebraicType::I8 => BTreeI8(<_>::default()),
                AlgebraicType::U8 => BTreeU8(<_>::default()),
                AlgebraicType::I16 => BTreeI16(<_>::default()),
                AlgebraicType::U16 => BTreeU16(<_>::default()),
                AlgebraicType::I32 => BTreeI32(<_>::default()),
                AlgebraicType::U32 => BTreeU32(<_>::default()),
                AlgebraicType::I64 => BTreeI64(<_>::default()),
                AlgebraicType::U64 => BTreeU64(<_>::default()),
                AlgebraicType::I128 => BTreeI128(<_>::default()),
                AlgebraicType::U128 => BTreeU128(<_>::default()),
                AlgebraicType::I256 => BTreeI256(<_>::default()),
                AlgebraicType::U256 => BTreeU256(<_>::default()),
                AlgebraicType::F32 => BTreeF32(<_>::default()),
                AlgebraicType::F64 => BTreeF64(<_>::default()),
                AlgebraicType::String => BTreeString(<_>::default()),

                // For a plain enum, use `u8` as the native type.
                AlgebraicType::Sum(sum) if sum.is_simple_enum() => BTreeSumTag(<_>::default()),

                ty => match required_bytes_key_size(ty, true) {
                    Some(..=BYTES_KEY_SIZE_8_B) => BTreeBytesKey8(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_16_B) => BTreeBytesKey16(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_32_B) => BTreeBytesKey32(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_64_B) => BTreeBytesKey64(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_128_B) => BTreeBytesKey128(<_>::default()),
                    // The key type cannot use the fixed byte key optimization,
                    // so use a map keyed on `AlgebraicValue`.
                    Some(_) | None => BTreeAV(<_>::default()),
                },
            }
        }
    }

    /// Returns a new hash index with key being of `key_type`.
    fn new_hash_index(key_type: &AlgebraicType, is_unique: bool) -> Self {
        use TypedIndex::*;

        // If the index is on a single column of a primitive type, string, or plain enum,
        // use a homogeneous map with a native key type.
        if is_unique {
            match key_type {
                AlgebraicType::Bool => UniqueHashBool(<_>::default()),
                AlgebraicType::I8 => UniqueHashI8(<_>::default()),
                AlgebraicType::U8 => UniqueHashU8(<_>::default()),
                AlgebraicType::I16 => UniqueHashI16(<_>::default()),
                AlgebraicType::U16 => UniqueHashU16(<_>::default()),
                AlgebraicType::I32 => UniqueHashI32(<_>::default()),
                AlgebraicType::U32 => UniqueHashU32(<_>::default()),
                AlgebraicType::I64 => UniqueHashI64(<_>::default()),
                AlgebraicType::U64 => UniqueHashU64(<_>::default()),
                AlgebraicType::I128 => UniqueHashI128(<_>::default()),
                AlgebraicType::U128 => UniqueHashU128(<_>::default()),
                AlgebraicType::I256 => UniqueHashI256(<_>::default()),
                AlgebraicType::U256 => UniqueHashU256(<_>::default()),
                AlgebraicType::F32 => UniqueHashF32(<_>::default()),
                AlgebraicType::F64 => UniqueHashF64(<_>::default()),
                AlgebraicType::String => UniqueHashString(<_>::default()),
                // For a plain enum, use `u8` as the native type.
                // We use a direct index here
                AlgebraicType::Sum(sum) if sum.is_simple_enum() => UniqueHashSumTag(<_>::default()),

                ty => match required_bytes_key_size(ty, false) {
                    Some(..=BYTES_KEY_SIZE_8_H) => UniqueHashBytesKey8(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_24_H) => UniqueHashBytesKey24(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_56_H) => UniqueHashBytesKey56(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_120_H) => UniqueHashBytesKey120(<_>::default()),
                    // The key type cannot use the fixed byte key optimization,
                    // so use a map keyed on `AlgebraicValue`.
                    Some(_) | None => UniqueHashAV(<_>::default()),
                },
            }
        } else {
            match key_type {
                AlgebraicType::Bool => HashBool(<_>::default()),
                AlgebraicType::I8 => HashI8(<_>::default()),
                AlgebraicType::U8 => HashU8(<_>::default()),
                AlgebraicType::I16 => HashI16(<_>::default()),
                AlgebraicType::U16 => HashU16(<_>::default()),
                AlgebraicType::I32 => HashI32(<_>::default()),
                AlgebraicType::U32 => HashU32(<_>::default()),
                AlgebraicType::I64 => HashI64(<_>::default()),
                AlgebraicType::U64 => HashU64(<_>::default()),
                AlgebraicType::I128 => HashI128(<_>::default()),
                AlgebraicType::U128 => HashU128(<_>::default()),
                AlgebraicType::I256 => HashI256(<_>::default()),
                AlgebraicType::U256 => HashU256(<_>::default()),
                AlgebraicType::F32 => HashF32(<_>::default()),
                AlgebraicType::F64 => HashF64(<_>::default()),
                AlgebraicType::String => HashString(<_>::default()),

                // For a plain enum, use `u8` as the native type.
                AlgebraicType::Sum(sum) if sum.is_simple_enum() => HashSumTag(<_>::default()),

                ty => match required_bytes_key_size(ty, false) {
                    Some(..=BYTES_KEY_SIZE_8_H) => HashBytesKey8(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_24_H) => HashBytesKey24(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_56_H) => HashBytesKey56(<_>::default()),
                    Some(..=BYTES_KEY_SIZE_120_H) => HashBytesKey120(<_>::default()),
                    // The key type cannot use the fixed byte key optimization,
                    // so use a map keyed on `AlgebraicValue`.
                    Some(_) | None => HashAV(<_>::default()),
                },
            }
        }
    }

    /// Clones the structure of this index but not the indexed elements,
    /// so the returned index is empty.
    fn clone_structure(&self) -> Self {
        same_for_all_types!(self, this => this.clone_structure().into())
    }

    /// Returns whether this is a unique index or not.
    fn is_unique(&self) -> bool {
        use TypedIndex::*;
        match self {
            BTreeBool(_) | BTreeU8(_) | BTreeSumTag(_) | BTreeI8(_) | BTreeU16(_) | BTreeI16(_) | BTreeU32(_)
            | BTreeI32(_) | BTreeU64(_) | BTreeI64(_) | BTreeU128(_) | BTreeI128(_) | BTreeU256(_) | BTreeI256(_)
            | BTreeF32(_) | BTreeF64(_) | BTreeString(_) | BTreeAV(_) | BTreeBytesKey8(_) | BTreeBytesKey16(_)
            | BTreeBytesKey32(_) | BTreeBytesKey64(_) | BTreeBytesKey128(_) | HashBool(_) | HashU8(_)
            | HashSumTag(_) | HashI8(_) | HashU16(_) | HashI16(_) | HashU32(_) | HashI32(_) | HashU64(_)
            | HashI64(_) | HashU128(_) | HashI128(_) | HashU256(_) | HashI256(_) | HashF32(_) | HashF64(_)
            | HashString(_) | HashAV(_) | HashBytesKey8(_) | HashBytesKey24(_) | HashBytesKey56(_)
            | HashBytesKey120(_) => false,
            UniqueBTreeBool(_)
            | UniqueBTreeU8(_)
            | UniqueBTreeSumTag(_)
            | UniqueBTreeI8(_)
            | UniqueBTreeU16(_)
            | UniqueBTreeI16(_)
            | UniqueBTreeU32(_)
            | UniqueBTreeI32(_)
            | UniqueBTreeU64(_)
            | UniqueBTreeI64(_)
            | UniqueBTreeU128(_)
            | UniqueBTreeI128(_)
            | UniqueBTreeU256(_)
            | UniqueBTreeI256(_)
            | UniqueBTreeF32(_)
            | UniqueBTreeF64(_)
            | UniqueBTreeString(_)
            | UniqueBTreeAV(_)
            | UniqueBTreeBytesKey8(_)
            | UniqueBTreeBytesKey16(_)
            | UniqueBTreeBytesKey32(_)
            | UniqueBTreeBytesKey64(_)
            | UniqueBTreeBytesKey128(_)
            | UniqueHashBool(_)
            | UniqueHashU8(_)
            | UniqueHashSumTag(_)
            | UniqueHashI8(_)
            | UniqueHashU16(_)
            | UniqueHashI16(_)
            | UniqueHashU32(_)
            | UniqueHashI32(_)
            | UniqueHashU64(_)
            | UniqueHashI64(_)
            | UniqueHashU128(_)
            | UniqueHashI128(_)
            | UniqueHashU256(_)
            | UniqueHashI256(_)
            | UniqueHashF32(_)
            | UniqueHashF64(_)
            | UniqueHashString(_)
            | UniqueHashAV(_)
            | UniqueHashBytesKey8(_)
            | UniqueHashBytesKey24(_)
            | UniqueHashBytesKey56(_)
            | UniqueHashBytesKey120(_)
            | UniqueDirectU8(_)
            | UniqueDirectSumTag(_)
            | UniqueDirectU16(_)
            | UniqueDirectU32(_)
            | UniqueDirectU64(_) => true,
        }
    }

    /// Returns whether this index supports range queries.
    fn is_ranged(&self) -> bool {
        fn is_ranged<I: Index>(_: &I) -> bool {
            I::IS_RANGED
        }
        same_for_all_types!(self, this => is_ranged(this))
    }

    /// Add the relation `key -> ptr` to the index.
    ///
    /// Returns `Errs(existing_row)` if this index was a unique index that was violated.
    /// The index is not inserted to in that case.
    #[inline]
    fn insert(&mut self, key: TypedIndexKey<'_>, ptr: RowPointer) -> Result<(), RowPointer> {
        /// Avoid inlining the closure into the common path.
        #[cold]
        #[inline(never)]
        fn outlined_call<R>(work: impl FnOnce() -> R) -> R {
            work()
        }

        fn direct<K: KeySize + Ord + ToFromUsize>(
            index: &mut UniqueDirectIndex<K>,
            key: K,
            ptr: RowPointer,
        ) -> (Result<(), RowPointer>, Option<TypedIndex>)
        where
            TypedIndex: From<UniqueBTreeIndex<K>>,
        {
            match index.insert_maybe_despecialize(key, ptr) {
                Ok(res) => (res, None),
                Err(Despecialize) => outlined_call(|| {
                    let mut index = index.into_btree();
                    let res = index.insert(key, ptr);
                    (res, Some(index.into()))
                }),
            }
        }

        use TypedIndex::*;
        use TypedIndexKey::*;
        let (res, new) = match (&mut *self, key) {
            (BTreeBool(i), Bool(k)) => (i.insert(k, ptr), None),
            (BTreeU8(i), U8(k)) => (i.insert(k, ptr), None),
            (BTreeSumTag(i), SumTag(k)) => (i.insert(k, ptr), None),
            (BTreeI8(i), I8(k)) => (i.insert(k, ptr), None),
            (BTreeU16(i), U16(k)) => (i.insert(k, ptr), None),
            (BTreeI16(i), I16(k)) => (i.insert(k, ptr), None),
            (BTreeU32(i), U32(k)) => (i.insert(k, ptr), None),
            (BTreeI32(i), I32(k)) => (i.insert(k, ptr), None),
            (BTreeU64(i), U64(k)) => (i.insert(k, ptr), None),
            (BTreeI64(i), I64(k)) => (i.insert(k, ptr), None),
            (BTreeU128(i), U128(k)) => (i.insert(k, ptr), None),
            (BTreeI128(i), I128(k)) => (i.insert(k, ptr), None),
            (BTreeU256(i), U256(k)) => (i.insert(k, ptr), None),
            (BTreeI256(i), I256(k)) => (i.insert(k, ptr), None),
            (BTreeF32(i), F32(k)) => (i.insert(k, ptr), None),
            (BTreeF64(i), F64(k)) => (i.insert(k, ptr), None),
            (BTreeString(i), String(k)) => (i.insert(k.into_owned(), ptr), None),
            (BTreeAV(i), AV(k)) => (i.insert(k.into_owned(), ptr), None),
            (BTreeBytesKey8(i), BytesKey8B(k)) => (i.insert(k, ptr), None),
            (BTreeBytesKey16(i), BytesKey16(k)) => (i.insert(k, ptr), None),
            (BTreeBytesKey32(i), BytesKey32(k)) => (i.insert(k, ptr), None),
            (BTreeBytesKey64(i), BytesKey64(k)) => (i.insert(k, ptr), None),
            (BTreeBytesKey128(i), BytesKey128(k)) => (i.insert(k, ptr), None),
            (HashBool(i), Bool(k)) => (i.insert(k, ptr), None),
            (HashU8(i), U8(k)) => (i.insert(k, ptr), None),
            (HashSumTag(i), SumTag(k)) => (i.insert(k, ptr), None),
            (HashI8(i), I8(k)) => (i.insert(k, ptr), None),
            (HashU16(i), U16(k)) => (i.insert(k, ptr), None),
            (HashI16(i), I16(k)) => (i.insert(k, ptr), None),
            (HashU32(i), U32(k)) => (i.insert(k, ptr), None),
            (HashI32(i), I32(k)) => (i.insert(k, ptr), None),
            (HashU64(i), U64(k)) => (i.insert(k, ptr), None),
            (HashI64(i), I64(k)) => (i.insert(k, ptr), None),
            (HashU128(i), U128(k)) => (i.insert(k, ptr), None),
            (HashI128(i), I128(k)) => (i.insert(k, ptr), None),
            (HashU256(i), U256(k)) => (i.insert(k, ptr), None),
            (HashI256(i), I256(k)) => (i.insert(k, ptr), None),
            (HashF32(i), F32(k)) => (i.insert(k, ptr), None),
            (HashF64(i), F64(k)) => (i.insert(k, ptr), None),
            (HashString(i), String(k)) => (i.insert(k.into_owned(), ptr), None),
            (HashAV(i), AV(k)) => (i.insert(k.into_owned(), ptr), None),
            (HashBytesKey8(i), BytesKey8H(k)) => (i.insert(k, ptr), None),
            (HashBytesKey24(i), BytesKey24(k)) => (i.insert(k, ptr), None),
            (HashBytesKey56(i), BytesKey56(k)) => (i.insert(k, ptr), None),
            (HashBytesKey120(i), BytesKey120(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeBool(i), Bool(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU8(i), U8(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeSumTag(i), SumTag(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI8(i), I8(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU16(i), U16(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI16(i), I16(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU32(i), U32(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI32(i), I32(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU64(i), U64(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI64(i), I64(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU128(i), U128(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI128(i), I128(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeU256(i), U256(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeI256(i), I256(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeF32(i), F32(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeF64(i), F64(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeString(i), String(k)) => (i.insert(k.into_owned(), ptr), None),
            (UniqueBTreeAV(i), AV(k)) => (i.insert(k.into_owned(), ptr), None),
            (UniqueBTreeBytesKey8(i), BytesKey8B(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeBytesKey16(i), BytesKey16(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeBytesKey32(i), BytesKey32(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeBytesKey64(i), BytesKey64(k)) => (i.insert(k, ptr), None),
            (UniqueBTreeBytesKey128(i), BytesKey128(k)) => (i.insert(k, ptr), None),
            (UniqueHashBool(i), Bool(k)) => (i.insert(k, ptr), None),
            (UniqueHashU8(i), U8(k)) => (i.insert(k, ptr), None),
            (UniqueHashSumTag(i), SumTag(k)) => (i.insert(k, ptr), None),
            (UniqueHashI8(i), I8(k)) => (i.insert(k, ptr), None),
            (UniqueHashU16(i), U16(k)) => (i.insert(k, ptr), None),
            (UniqueHashI16(i), I16(k)) => (i.insert(k, ptr), None),
            (UniqueHashU32(i), U32(k)) => (i.insert(k, ptr), None),
            (UniqueHashI32(i), I32(k)) => (i.insert(k, ptr), None),
            (UniqueHashU64(i), U64(k)) => (i.insert(k, ptr), None),
            (UniqueHashI64(i), I64(k)) => (i.insert(k, ptr), None),
            (UniqueHashU128(i), U128(k)) => (i.insert(k, ptr), None),
            (UniqueHashI128(i), I128(k)) => (i.insert(k, ptr), None),
            (UniqueHashU256(i), U256(k)) => (i.insert(k, ptr), None),
            (UniqueHashI256(i), I256(k)) => (i.insert(k, ptr), None),
            (UniqueHashF32(i), F32(k)) => (i.insert(k, ptr), None),
            (UniqueHashF64(i), F64(k)) => (i.insert(k, ptr), None),
            (UniqueHashString(i), String(k)) => (i.insert(k.into_owned(), ptr), None),
            (UniqueHashAV(i), AV(k)) => (i.insert(k.into_owned(), ptr), None),
            (UniqueHashBytesKey8(i), BytesKey8H(k)) => (i.insert(k, ptr), None),
            (UniqueHashBytesKey24(i), BytesKey24(k)) => (i.insert(k, ptr), None),
            (UniqueHashBytesKey56(i), BytesKey56(k)) => (i.insert(k, ptr), None),
            (UniqueHashBytesKey120(i), BytesKey120(k)) => (i.insert(k, ptr), None),
            (UniqueDirectSumTag(i), SumTag(k)) => (i.insert(k, ptr), None),

            (UniqueDirectU8(i), U8(k)) => direct(i, k, ptr),
            (UniqueDirectU16(i), U16(k)) => direct(i, k, ptr),
            (UniqueDirectU32(i), U32(k)) => direct(i, k, ptr),
            (UniqueDirectU64(i), U64(k)) => direct(i, k, ptr),

            _ => panic!("{}", WRONG_TYPE),
        };

        if let Some(new) = new {
            *self = new;
        }

        res
    }

    /// Remove the relation `key -> ptr` from the index.
    ///
    /// Returns whether the row was present and has now been deleted.
    ///
    /// Panics if `key` is inconsistent with `self`.
    #[inline]
    fn delete(&mut self, key: &TypedIndexKey<'_>, ptr: RowPointer) -> bool {
        use TypedIndex::*;
        use TypedIndexKey::*;
        match (self, key) {
            (BTreeBool(i), Bool(k)) => i.delete(k, ptr),
            (BTreeU8(i), U8(k)) => i.delete(k, ptr),
            (BTreeSumTag(i), SumTag(k)) => i.delete(k, ptr),
            (BTreeI8(i), I8(k)) => i.delete(k, ptr),
            (BTreeU16(i), U16(k)) => i.delete(k, ptr),
            (BTreeI16(i), I16(k)) => i.delete(k, ptr),
            (BTreeU32(i), U32(k)) => i.delete(k, ptr),
            (BTreeI32(i), I32(k)) => i.delete(k, ptr),
            (BTreeU64(i), U64(k)) => i.delete(k, ptr),
            (BTreeI64(i), I64(k)) => i.delete(k, ptr),
            (BTreeU128(i), U128(k)) => i.delete(k, ptr),
            (BTreeI128(i), I128(k)) => i.delete(k, ptr),
            (BTreeU256(i), U256(k)) => i.delete(k, ptr),
            (BTreeI256(i), I256(k)) => i.delete(k, ptr),
            (BTreeF32(i), F32(k)) => i.delete(k, ptr),
            (BTreeF64(i), F64(k)) => i.delete(k, ptr),
            (BTreeString(i), String(k)) => i.delete(k.borrow(), ptr),
            (BTreeAV(i), AV(k)) => i.delete(k.borrow(), ptr),
            (BTreeBytesKey8(i), BytesKey8B(k)) => i.delete(k, ptr),
            (BTreeBytesKey16(i), BytesKey16(k)) => i.delete(k, ptr),
            (BTreeBytesKey32(i), BytesKey32(k)) => i.delete(k, ptr),
            (BTreeBytesKey64(i), BytesKey64(k)) => i.delete(k, ptr),
            (BTreeBytesKey128(i), BytesKey128(k)) => i.delete(k, ptr),
            (HashBool(i), Bool(k)) => i.delete(k, ptr),
            (HashU8(i), U8(k)) => i.delete(k, ptr),
            (HashSumTag(i), SumTag(k)) => i.delete(k, ptr),
            (HashI8(i), I8(k)) => i.delete(k, ptr),
            (HashU16(i), U16(k)) => i.delete(k, ptr),
            (HashI16(i), I16(k)) => i.delete(k, ptr),
            (HashU32(i), U32(k)) => i.delete(k, ptr),
            (HashI32(i), I32(k)) => i.delete(k, ptr),
            (HashU64(i), U64(k)) => i.delete(k, ptr),
            (HashI64(i), I64(k)) => i.delete(k, ptr),
            (HashU128(i), U128(k)) => i.delete(k, ptr),
            (HashI128(i), I128(k)) => i.delete(k, ptr),
            (HashU256(i), U256(k)) => i.delete(k, ptr),
            (HashI256(i), I256(k)) => i.delete(k, ptr),
            (HashF32(i), F32(k)) => i.delete(k, ptr),
            (HashF64(i), F64(k)) => i.delete(k, ptr),
            (HashString(i), String(k)) => i.delete(k.borrow(), ptr),
            (HashAV(i), AV(k)) => i.delete(k.borrow(), ptr),
            (HashBytesKey8(i), BytesKey8H(k)) => i.delete(k, ptr),
            (HashBytesKey24(i), BytesKey24(k)) => i.delete(k, ptr),
            (HashBytesKey56(i), BytesKey56(k)) => i.delete(k, ptr),
            (HashBytesKey120(i), BytesKey120(k)) => i.delete(k, ptr),
            (UniqueBTreeBool(i), Bool(k)) => i.delete(k, ptr),
            (UniqueBTreeU8(i), U8(k)) => i.delete(k, ptr),
            (UniqueBTreeSumTag(i), SumTag(k)) => i.delete(k, ptr),
            (UniqueBTreeI8(i), I8(k)) => i.delete(k, ptr),
            (UniqueBTreeU16(i), U16(k)) => i.delete(k, ptr),
            (UniqueBTreeI16(i), I16(k)) => i.delete(k, ptr),
            (UniqueBTreeU32(i), U32(k)) => i.delete(k, ptr),
            (UniqueBTreeI32(i), I32(k)) => i.delete(k, ptr),
            (UniqueBTreeU64(i), U64(k)) => i.delete(k, ptr),
            (UniqueBTreeI64(i), I64(k)) => i.delete(k, ptr),
            (UniqueBTreeU128(i), U128(k)) => i.delete(k, ptr),
            (UniqueBTreeI128(i), I128(k)) => i.delete(k, ptr),
            (UniqueBTreeU256(i), U256(k)) => i.delete(k, ptr),
            (UniqueBTreeI256(i), I256(k)) => i.delete(k, ptr),
            (UniqueBTreeF32(i), F32(k)) => i.delete(k, ptr),
            (UniqueBTreeF64(i), F64(k)) => i.delete(k, ptr),
            (UniqueBTreeString(i), String(k)) => i.delete(k.borrow(), ptr),
            (UniqueBTreeAV(i), AV(k)) => i.delete(k.borrow(), ptr),
            (UniqueBTreeBytesKey8(i), BytesKey8B(k)) => i.delete(k, ptr),
            (UniqueBTreeBytesKey16(i), BytesKey16(k)) => i.delete(k, ptr),
            (UniqueBTreeBytesKey32(i), BytesKey32(k)) => i.delete(k, ptr),
            (UniqueBTreeBytesKey64(i), BytesKey64(k)) => i.delete(k, ptr),
            (UniqueBTreeBytesKey128(i), BytesKey128(k)) => i.delete(k, ptr),
            (UniqueHashBool(i), Bool(k)) => i.delete(k, ptr),
            (UniqueHashU8(i), U8(k)) => i.delete(k, ptr),
            (UniqueHashSumTag(i), SumTag(k)) => i.delete(k, ptr),
            (UniqueHashI8(i), I8(k)) => i.delete(k, ptr),
            (UniqueHashU16(i), U16(k)) => i.delete(k, ptr),
            (UniqueHashI16(i), I16(k)) => i.delete(k, ptr),
            (UniqueHashU32(i), U32(k)) => i.delete(k, ptr),
            (UniqueHashI32(i), I32(k)) => i.delete(k, ptr),
            (UniqueHashU64(i), U64(k)) => i.delete(k, ptr),
            (UniqueHashI64(i), I64(k)) => i.delete(k, ptr),
            (UniqueHashU128(i), U128(k)) => i.delete(k, ptr),
            (UniqueHashI128(i), I128(k)) => i.delete(k, ptr),
            (UniqueHashU256(i), U256(k)) => i.delete(k, ptr),
            (UniqueHashI256(i), I256(k)) => i.delete(k, ptr),
            (UniqueHashF32(i), F32(k)) => i.delete(k, ptr),
            (UniqueHashF64(i), F64(k)) => i.delete(k, ptr),
            (UniqueHashString(i), String(k)) => i.delete(k.borrow(), ptr),
            (UniqueHashAV(i), AV(k)) => i.delete(k.borrow(), ptr),
            (UniqueHashBytesKey8(i), BytesKey8H(k)) => i.delete(k, ptr),
            (UniqueHashBytesKey24(i), BytesKey24(k)) => i.delete(k, ptr),
            (UniqueHashBytesKey56(i), BytesKey56(k)) => i.delete(k, ptr),
            (UniqueHashBytesKey120(i), BytesKey120(k)) => i.delete(k, ptr),
            (UniqueDirectSumTag(i), SumTag(k)) => i.delete(k, ptr),
            (UniqueDirectU8(i), U8(k)) => i.delete(k, ptr),
            (UniqueDirectU16(i), U16(k)) => i.delete(k, ptr),
            (UniqueDirectU32(i), U32(k)) => i.delete(k, ptr),
            (UniqueDirectU64(i), U64(k)) => i.delete(k, ptr),
            _ => panic!("{}", WRONG_TYPE),
        }
    }

    #[inline]
    fn seek_point(&self, key: &TypedIndexKey<'_>) -> TypedIndexPointIter<'_> {
        use TypedIndex::*;
        use TypedIndexKey::*;
        match (self, key) {
            (BTreeBool(this), Bool(key)) => this.seek_point(key).into(),
            (BTreeU8(this), U8(key)) => this.seek_point(key).into(),
            (BTreeSumTag(this), SumTag(key)) => this.seek_point(key).into(),
            (BTreeI8(this), I8(key)) => this.seek_point(key).into(),
            (BTreeU16(this), U16(key)) => this.seek_point(key).into(),
            (BTreeI16(this), I16(key)) => this.seek_point(key).into(),
            (BTreeU32(this), U32(key)) => this.seek_point(key).into(),
            (BTreeI32(this), I32(key)) => this.seek_point(key).into(),
            (BTreeU64(this), U64(key)) => this.seek_point(key).into(),
            (BTreeI64(this), I64(key)) => this.seek_point(key).into(),
            (BTreeU128(this), U128(key)) => this.seek_point(key).into(),
            (BTreeI128(this), I128(key)) => this.seek_point(key).into(),
            (BTreeU256(this), U256(key)) => this.seek_point(key).into(),
            (BTreeI256(this), I256(key)) => this.seek_point(key).into(),
            (BTreeF32(this), F32(key)) => this.seek_point(key).into(),
            (BTreeF64(this), F64(key)) => this.seek_point(key).into(),
            (BTreeString(this), String(key)) => this.seek_point(key.borrow()).into(),
            (BTreeAV(this), AV(key)) => this.seek_point(key.borrow()).into(),
            (BTreeBytesKey8(this), BytesKey8B(key)) => this.seek_point(key).into(),
            (BTreeBytesKey16(this), BytesKey16(key)) => this.seek_point(key).into(),
            (BTreeBytesKey32(this), BytesKey32(key)) => this.seek_point(key).into(),
            (BTreeBytesKey64(this), BytesKey64(key)) => this.seek_point(key).into(),
            (BTreeBytesKey128(this), BytesKey128(key)) => this.seek_point(key).into(),
            (HashBool(this), Bool(key)) => this.seek_point(key).into(),
            (HashU8(this), U8(key)) => this.seek_point(key).into(),
            (HashSumTag(this), SumTag(key)) => this.seek_point(key).into(),
            (HashI8(this), I8(key)) => this.seek_point(key).into(),
            (HashU16(this), U16(key)) => this.seek_point(key).into(),
            (HashI16(this), I16(key)) => this.seek_point(key).into(),
            (HashU32(this), U32(key)) => this.seek_point(key).into(),
            (HashI32(this), I32(key)) => this.seek_point(key).into(),
            (HashU64(this), U64(key)) => this.seek_point(key).into(),
            (HashI64(this), I64(key)) => this.seek_point(key).into(),
            (HashU128(this), U128(key)) => this.seek_point(key).into(),
            (HashI128(this), I128(key)) => this.seek_point(key).into(),
            (HashU256(this), U256(key)) => this.seek_point(key).into(),
            (HashI256(this), I256(key)) => this.seek_point(key).into(),
            (HashF32(this), F32(key)) => this.seek_point(key).into(),
            (HashF64(this), F64(key)) => this.seek_point(key).into(),
            (HashString(this), String(key)) => this.seek_point(key.borrow()).into(),
            (HashAV(this), AV(key)) => this.seek_point(key.borrow()).into(),
            (HashBytesKey8(this), BytesKey8H(key)) => this.seek_point(key).into(),
            (HashBytesKey24(this), BytesKey24(key)) => this.seek_point(key).into(),
            (HashBytesKey56(this), BytesKey56(key)) => this.seek_point(key).into(),
            (HashBytesKey120(this), BytesKey120(key)) => this.seek_point(key).into(),
            (UniqueBTreeBool(this), Bool(key)) => this.seek_point(key).into(),
            (UniqueBTreeU8(this), U8(key)) => this.seek_point(key).into(),
            (UniqueBTreeSumTag(this), SumTag(key)) => this.seek_point(key).into(),
            (UniqueBTreeI8(this), I8(key)) => this.seek_point(key).into(),
            (UniqueBTreeU16(this), U16(key)) => this.seek_point(key).into(),
            (UniqueBTreeI16(this), I16(key)) => this.seek_point(key).into(),
            (UniqueBTreeU32(this), U32(key)) => this.seek_point(key).into(),
            (UniqueBTreeI32(this), I32(key)) => this.seek_point(key).into(),
            (UniqueBTreeU64(this), U64(key)) => this.seek_point(key).into(),
            (UniqueBTreeI64(this), I64(key)) => this.seek_point(key).into(),
            (UniqueBTreeU128(this), U128(key)) => this.seek_point(key).into(),
            (UniqueBTreeI128(this), I128(key)) => this.seek_point(key).into(),
            (UniqueBTreeU256(this), U256(key)) => this.seek_point(key).into(),
            (UniqueBTreeI256(this), I256(key)) => this.seek_point(key).into(),
            (UniqueBTreeF32(this), F32(key)) => this.seek_point(key).into(),
            (UniqueBTreeF64(this), F64(key)) => this.seek_point(key).into(),
            (UniqueBTreeString(this), String(key)) => this.seek_point(key.borrow()).into(),
            (UniqueBTreeAV(this), AV(key)) => this.seek_point(key.borrow()).into(),
            (UniqueBTreeBytesKey8(this), BytesKey8B(key)) => this.seek_point(key).into(),
            (UniqueBTreeBytesKey16(this), BytesKey16(key)) => this.seek_point(key).into(),
            (UniqueBTreeBytesKey32(this), BytesKey32(key)) => this.seek_point(key).into(),
            (UniqueBTreeBytesKey64(this), BytesKey64(key)) => this.seek_point(key).into(),
            (UniqueBTreeBytesKey128(this), BytesKey128(key)) => this.seek_point(key).into(),
            (UniqueHashBool(this), Bool(key)) => this.seek_point(key).into(),
            (UniqueHashU8(this), U8(key)) => this.seek_point(key).into(),
            (UniqueHashSumTag(this), SumTag(key)) => this.seek_point(key).into(),
            (UniqueHashI8(this), I8(key)) => this.seek_point(key).into(),
            (UniqueHashU16(this), U16(key)) => this.seek_point(key).into(),
            (UniqueHashI16(this), I16(key)) => this.seek_point(key).into(),
            (UniqueHashU32(this), U32(key)) => this.seek_point(key).into(),
            (UniqueHashI32(this), I32(key)) => this.seek_point(key).into(),
            (UniqueHashU64(this), U64(key)) => this.seek_point(key).into(),
            (UniqueHashI64(this), I64(key)) => this.seek_point(key).into(),
            (UniqueHashU128(this), U128(key)) => this.seek_point(key).into(),
            (UniqueHashI128(this), I128(key)) => this.seek_point(key).into(),
            (UniqueHashU256(this), U256(key)) => this.seek_point(key).into(),
            (UniqueHashI256(this), I256(key)) => this.seek_point(key).into(),
            (UniqueHashF32(this), F32(key)) => this.seek_point(key).into(),
            (UniqueHashF64(this), F64(key)) => this.seek_point(key).into(),
            (UniqueHashString(this), String(key)) => this.seek_point(key.borrow()).into(),
            (UniqueHashAV(this), AV(key)) => this.seek_point(key.borrow()).into(),
            (UniqueHashBytesKey8(this), BytesKey8H(key)) => this.seek_point(key).into(),
            (UniqueHashBytesKey24(this), BytesKey24(key)) => this.seek_point(key).into(),
            (UniqueHashBytesKey56(this), BytesKey56(key)) => this.seek_point(key).into(),
            (UniqueHashBytesKey120(this), BytesKey120(key)) => this.seek_point(key).into(),
            (UniqueDirectSumTag(this), SumTag(key)) => this.seek_point(key).into(),
            (UniqueDirectU8(this), U8(key)) => this.seek_point(key).into(),
            (UniqueDirectU16(this), U16(key)) => this.seek_point(key).into(),
            (UniqueDirectU32(this), U32(key)) => this.seek_point(key).into(),
            (UniqueDirectU64(this), U64(key)) => this.seek_point(key).into(),
            _ => panic!("{}", WRONG_TYPE),
        }
    }

    #[inline]
    fn iter(&self) -> TypedIndexIter<'_> {
        same_for_all_types!(self, this => this.iter().into())
    }

    #[inline]
    fn seek_range<'a>(
        &self,
        range: &impl RangeBounds<TypedIndexKey<'a>>,
    ) -> IndexSeekRangeResult<TypedIndexRangeIter<'_>> {
        // Copied from `RangeBounds::is_empty` as it's unstable.
        // TODO(centril): replace once stable.
        fn is_empty<T: PartialOrd>(bounds: &impl RangeBounds<T>) -> bool {
            use core::ops::Bound::*;
            !match (bounds.start_bound(), bounds.end_bound()) {
                (Unbounded, _) | (_, Unbounded) => true,
                (Included(start), Excluded(end))
                | (Excluded(start), Included(end))
                | (Excluded(start), Excluded(end)) => start < end,
                (Included(start), Included(end)) => start <= end,
            }
        }

        fn map<'a, 'b: 'a, T: 'a + ?Sized>(
            range: &'a impl RangeBounds<TypedIndexKey<'b>>,
            map: impl Copy + FnOnce(&'a TypedIndexKey<'b>) -> Option<&'a T>,
        ) -> impl RangeBounds<T> + 'a {
            let as_key = |v| map(v).expect(WRONG_TYPE);
            let start = range.start_bound().map(as_key);
            let end = range.end_bound().map(as_key);
            (start, end)
        }

        Ok(match self {
            // Non-rangd indices are not supported here.
            _ if !self.is_ranged() => return Err(IndexCannotSeekRange),

            // Ensure we don't panic inside `BTreeMap::seek_range`.
            _ if is_empty(range) => iter::empty().into(),

            Self::BTreeBool(this) => this.seek_range(&map(range, TypedIndexKey::as_bool)).into(),
            Self::BTreeU8(this) => this.seek_range(&map(range, TypedIndexKey::as_u8)).into(),
            Self::BTreeSumTag(this) => this.seek_range(&map(range, TypedIndexKey::as_sum_tag)).into(),
            Self::BTreeI8(this) => this.seek_range(&map(range, TypedIndexKey::as_i8)).into(),
            Self::BTreeU16(this) => this.seek_range(&map(range, TypedIndexKey::as_u16)).into(),
            Self::BTreeI16(this) => this.seek_range(&map(range, TypedIndexKey::as_i16)).into(),
            Self::BTreeU32(this) => this.seek_range(&map(range, TypedIndexKey::as_u32)).into(),
            Self::BTreeI32(this) => this.seek_range(&map(range, TypedIndexKey::as_i32)).into(),
            Self::BTreeU64(this) => this.seek_range(&map(range, TypedIndexKey::as_u64)).into(),
            Self::BTreeI64(this) => this.seek_range(&map(range, TypedIndexKey::as_i64)).into(),
            Self::BTreeU128(this) => this.seek_range(&map(range, TypedIndexKey::as_u128)).into(),
            Self::BTreeI128(this) => this.seek_range(&map(range, TypedIndexKey::as_i128)).into(),
            Self::BTreeU256(this) => this.seek_range(&map(range, TypedIndexKey::as_u256)).into(),
            Self::BTreeI256(this) => this.seek_range(&map(range, TypedIndexKey::as_i256)).into(),
            Self::BTreeF32(this) => this.seek_range(&map(range, TypedIndexKey::as_f32)).into(),
            Self::BTreeF64(this) => this.seek_range(&map(range, TypedIndexKey::as_f64)).into(),
            Self::BTreeString(this) => {
                let range = map(range, |k| k.as_string().map(|s| s.borrow()));
                this.seek_range(&range).into()
            }
            Self::BTreeAV(this) => this.seek_range(&map(range, |k| k.as_av().map(|s| s.borrow()))).into(),
            Self::BTreeBytesKey8(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key8_b)).into(),
            Self::BTreeBytesKey16(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key16)).into(),
            Self::BTreeBytesKey32(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key32)).into(),
            Self::BTreeBytesKey64(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key64)).into(),
            Self::BTreeBytesKey128(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key128)).into(),
            Self::UniqueBTreeBool(this) => this.seek_range(&map(range, TypedIndexKey::as_bool)).into(),
            Self::UniqueBTreeU8(this) => this.seek_range(&map(range, TypedIndexKey::as_u8)).into(),
            Self::UniqueBTreeSumTag(this) => this.seek_range(&map(range, TypedIndexKey::as_sum_tag)).into(),
            Self::UniqueBTreeI8(this) => this.seek_range(&map(range, TypedIndexKey::as_i8)).into(),
            Self::UniqueBTreeU16(this) => this.seek_range(&map(range, TypedIndexKey::as_u16)).into(),
            Self::UniqueBTreeI16(this) => this.seek_range(&map(range, TypedIndexKey::as_i16)).into(),
            Self::UniqueBTreeU32(this) => this.seek_range(&map(range, TypedIndexKey::as_u32)).into(),
            Self::UniqueBTreeI32(this) => this.seek_range(&map(range, TypedIndexKey::as_i32)).into(),
            Self::UniqueBTreeU64(this) => this.seek_range(&map(range, TypedIndexKey::as_u64)).into(),
            Self::UniqueBTreeI64(this) => this.seek_range(&map(range, TypedIndexKey::as_i64)).into(),
            Self::UniqueBTreeU128(this) => this.seek_range(&map(range, TypedIndexKey::as_u128)).into(),
            Self::UniqueBTreeI128(this) => this.seek_range(&map(range, TypedIndexKey::as_i128)).into(),
            Self::UniqueBTreeU256(this) => this.seek_range(&map(range, TypedIndexKey::as_u256)).into(),
            Self::UniqueBTreeI256(this) => this.seek_range(&map(range, TypedIndexKey::as_i256)).into(),
            Self::UniqueBTreeF32(this) => this.seek_range(&map(range, TypedIndexKey::as_f32)).into(),
            Self::UniqueBTreeF64(this) => this.seek_range(&map(range, TypedIndexKey::as_f64)).into(),
            Self::UniqueBTreeString(this) => {
                let range = map(range, |k| k.as_string().map(|s| s.borrow()));
                this.seek_range(&range).into()
            }
            Self::UniqueBTreeAV(this) => this.seek_range(&map(range, |k| k.as_av().map(|s| s.borrow()))).into(),
            Self::UniqueBTreeBytesKey8(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key8_b)).into(),
            Self::UniqueBTreeBytesKey16(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key16)).into(),
            Self::UniqueBTreeBytesKey32(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key32)).into(),
            Self::UniqueBTreeBytesKey64(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key64)).into(),
            Self::UniqueBTreeBytesKey128(this) => this.seek_range(&map(range, TypedIndexKey::as_bytes_key128)).into(),
            Self::UniqueDirectSumTag(this) => this.seek_range(&map(range, TypedIndexKey::as_sum_tag)).into(),
            Self::UniqueDirectU8(this) => this.seek_range(&map(range, TypedIndexKey::as_u8)).into(),
            Self::UniqueDirectU16(this) => this.seek_range(&map(range, TypedIndexKey::as_u16)).into(),
            Self::UniqueDirectU32(this) => this.seek_range(&map(range, TypedIndexKey::as_u32)).into(),
            Self::UniqueDirectU64(this) => this.seek_range(&map(range, TypedIndexKey::as_u64)).into(),

            _ => unreachable!("all index kinds should have been covered"),
        })
    }

    fn clear(&mut self) {
        same_for_all_types!(self, this => this.clear())
    }

    #[allow(unused)] // used only by tests
    fn is_empty(&self) -> bool {
        self.num_rows() == 0
    }

    /// The number of rows stored in this index.
    ///
    /// Note that, for non-unique indexes, this may be larger than [`Self::num_keys`].
    ///
    /// This method runs in constant time.
    fn num_rows(&self) -> usize {
        same_for_all_types!(self, this => this.num_rows())
    }

    fn num_keys(&self) -> usize {
        same_for_all_types!(self, this => this.num_keys())
    }

    /// The number of bytes stored in keys in this index.
    ///
    /// For non-unique indexes, duplicate keys are counted once for each row that refers to them,
    /// even though the internal storage may deduplicate them as an optimization.
    ///
    /// This method runs in constant time.
    ///
    /// See the [`KeySize`] trait for more details on how this method computes its result.
    pub fn num_key_bytes(&self) -> u64 {
        same_for_all_types!(self, this => this.num_key_bytes())
    }

    define_uniqueness_conversions! {
        btree {
            BTreeBool <=> UniqueBTreeBool : |k: &bool, _: &AlgebraicType| AlgebraicValue::Bool(*k),
            BTreeU8 <=> UniqueBTreeU8 : |k: &u8, _: &AlgebraicType| AlgebraicValue::U8(*k),
            BTreeSumTag <=> UniqueBTreeSumTag : |k: &SumTag, _: &AlgebraicType| AlgebraicValue::U8(k.0),
            BTreeI8 <=> UniqueBTreeI8 : |k: &i8, _: &AlgebraicType| AlgebraicValue::I8(*k),
            BTreeU16 <=> UniqueBTreeU16 : |k: &u16, _: &AlgebraicType| AlgebraicValue::U16(*k),
            BTreeI16 <=> UniqueBTreeI16 : |k: &i16, _: &AlgebraicType| AlgebraicValue::I16(*k),
            BTreeU32 <=> UniqueBTreeU32 : |k: &u32, _: &AlgebraicType| AlgebraicValue::U32(*k),
            BTreeI32 <=> UniqueBTreeI32 : |k: &i32, _: &AlgebraicType| AlgebraicValue::I32(*k),
            BTreeU64 <=> UniqueBTreeU64 : |k: &u64, _: &AlgebraicType| AlgebraicValue::U64(*k),
            BTreeI64 <=> UniqueBTreeI64 : |k: &i64, _: &AlgebraicType| AlgebraicValue::I64(*k),
            BTreeU128 <=> UniqueBTreeU128 : |k: &u128, _: &AlgebraicType| AlgebraicValue::U128(Packed(*k)),
            BTreeI128 <=> UniqueBTreeI128 : |k: &i128, _: &AlgebraicType| AlgebraicValue::I128(Packed(*k)),
            BTreeU256 <=> UniqueBTreeU256 : |k: &u256, _: &AlgebraicType| AlgebraicValue::U256(Box::new(*k)),
            BTreeI256 <=> UniqueBTreeI256 : |k: &i256, _: &AlgebraicType| AlgebraicValue::I256(Box::new(*k)),
            BTreeF32 <=> UniqueBTreeF32 : |k: &F32, _: &AlgebraicType| AlgebraicValue::F32(*k),
            BTreeF64 <=> UniqueBTreeF64 : |k: &F64, _: &AlgebraicType| AlgebraicValue::F64(*k),
            BTreeString <=> UniqueBTreeString : |k: &str, _: &AlgebraicType| AlgebraicValue::String(k.into()),
            BTreeAV <=> UniqueBTreeAV : |k: &AlgebraicValue, _: &AlgebraicType| k.clone(),
            BTreeBytesKey8 <=> UniqueBTreeBytesKey8
                : |k: &RangeCompatBytesKey<BYTES_KEY_SIZE_8_B>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey8B(*k).into_algebraic_value(ty),
            BTreeBytesKey16 <=> UniqueBTreeBytesKey16
                : |k: &RangeCompatBytesKey<BYTES_KEY_SIZE_16_B>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey16(*k).into_algebraic_value(ty),
            BTreeBytesKey32 <=> UniqueBTreeBytesKey32
                : |k: &RangeCompatBytesKey<BYTES_KEY_SIZE_32_B>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey32(*k).into_algebraic_value(ty),
            BTreeBytesKey64 <=> UniqueBTreeBytesKey64
                : |k: &RangeCompatBytesKey<BYTES_KEY_SIZE_64_B>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey64(*k).into_algebraic_value(ty),
            BTreeBytesKey128 <=> UniqueBTreeBytesKey128
                : |k: &RangeCompatBytesKey<BYTES_KEY_SIZE_128_B>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey128(*k).into_algebraic_value(ty),
        }
        hash {
            HashBool <=> UniqueHashBool : |k: &bool, _: &AlgebraicType| AlgebraicValue::Bool(*k),
            HashU8 <=> UniqueHashU8 : |k: &u8, _: &AlgebraicType| AlgebraicValue::U8(*k),
            HashSumTag <=> UniqueHashSumTag : |k: &SumTag, _: &AlgebraicType| AlgebraicValue::U8(k.0),
            HashI8 <=> UniqueHashI8 : |k: &i8, _: &AlgebraicType| AlgebraicValue::I8(*k),
            HashU16 <=> UniqueHashU16 : |k: &u16, _: &AlgebraicType| AlgebraicValue::U16(*k),
            HashI16 <=> UniqueHashI16 : |k: &i16, _: &AlgebraicType| AlgebraicValue::I16(*k),
            HashU32 <=> UniqueHashU32 : |k: &u32, _: &AlgebraicType| AlgebraicValue::U32(*k),
            HashI32 <=> UniqueHashI32 : |k: &i32, _: &AlgebraicType| AlgebraicValue::I32(*k),
            HashU64 <=> UniqueHashU64 : |k: &u64, _: &AlgebraicType| AlgebraicValue::U64(*k),
            HashI64 <=> UniqueHashI64 : |k: &i64, _: &AlgebraicType| AlgebraicValue::I64(*k),
            HashU128 <=> UniqueHashU128 : |k: &u128, _: &AlgebraicType| AlgebraicValue::U128(Packed(*k)),
            HashI128 <=> UniqueHashI128 : |k: &i128, _: &AlgebraicType| AlgebraicValue::I128(Packed(*k)),
            HashU256 <=> UniqueHashU256 : |k: &u256, _: &AlgebraicType| AlgebraicValue::U256(Box::new(*k)),
            HashI256 <=> UniqueHashI256 : |k: &i256, _: &AlgebraicType| AlgebraicValue::I256(Box::new(*k)),
            HashF32 <=> UniqueHashF32 : |k: &F32, _: &AlgebraicType| AlgebraicValue::F32(*k),
            HashF64 <=> UniqueHashF64 : |k: &F64, _: &AlgebraicType| AlgebraicValue::F64(*k),
            HashString <=> UniqueHashString : |k: &str, _: &AlgebraicType| AlgebraicValue::String(k.into()),
            HashAV <=> UniqueHashAV : |k: &AlgebraicValue, _: &AlgebraicType| k.clone(),
            HashBytesKey8 <=> UniqueHashBytesKey8
                : |k: &BytesKey<BYTES_KEY_SIZE_8_H>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey8H(*k).into_algebraic_value(ty),
            HashBytesKey24 <=> UniqueHashBytesKey24
                : |k: &BytesKey<BYTES_KEY_SIZE_24_H>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey24(*k).into_algebraic_value(ty),
            HashBytesKey56 <=> UniqueHashBytesKey56
                : |k: &BytesKey<BYTES_KEY_SIZE_56_H>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey56(*k).into_algebraic_value(ty),
            HashBytesKey120 <=> UniqueHashBytesKey120
                : |k: &BytesKey<BYTES_KEY_SIZE_120_H>, ty: &AlgebraicType|
                    TypedIndexKey::BytesKey120(*k).into_algebraic_value(ty),
        }
    }

    /// Convert this non-unique index to a unique index in place.
    ///
    /// Returns `Ok(())` if the index was already unique or was successfully converted.
    /// Returns `Err(ptr)` where `ptr` witnesses a duplicate key, leaving `self` unchanged.
    fn make_unique(&mut self) -> Result<(), RowPointer> {
        if self.is_unique() {
            return Ok(());
        }

        let dummy = Self::BTreeBool(<_>::default());
        let old = core::mem::replace(self, dummy);
        match old.try_make_unique() {
            Ok(new) => {
                *self = new;
                Ok(())
            }
            Err((restored, ptr)) => {
                *self = restored;
                Err(ptr)
            }
        }
    }

    /// Convert this unique index back to a non-unique index in place.
    ///
    /// No-op for already non-unique or direct indices.
    fn make_non_unique(&mut self) {
        let dummy = Self::BTreeBool(<_>::default());
        let old = core::mem::replace(self, dummy);
        *self = old.into_non_unique();
    }

    /// Returns every `(key, row pointer)` entry of a B-tree index,
    /// ordered by key, then by row pointer.
    ///
    /// Returns `None` for hash and direct indices, which have no key order to persist.
    fn iter_with_keys(&self) -> Option<Box<dyn Iterator<Item = (TypedIndexKey<'_>, RowPointer)> + '_>> {
        type Entries<'a> = Box<dyn Iterator<Item = (TypedIndexKey<'a>, RowPointer)> + 'a>;

        fn non_unique<'a, K: KeySize + Ord>(
            index: &'a BTreeIndex<K>,
            to_key: fn(&'a K) -> TypedIndexKey<'a>,
        ) -> Entries<'a> {
            Box::new(index.iter_with_keys().map(move |(k, ptr)| (to_key(k), ptr)))
        }

        fn unique<'a, K: KeySize + Ord>(
            index: &'a UniqueBTreeIndex<K>,
            to_key: fn(&'a K) -> TypedIndexKey<'a>,
        ) -> Entries<'a> {
            Box::new(index.iter_with_keys().map(move |(k, ptr)| (to_key(k), ptr)))
        }

        use TypedIndexKey as K;
        let entries = match self {
            Self::BTreeBool(index) => non_unique(index, |k| K::Bool(*k)),
            Self::BTreeU8(index) => non_unique(index, |k| K::U8(*k)),
            Self::BTreeSumTag(index) => non_unique(index, |k| K::SumTag(*k)),
            Self::BTreeI8(index) => non_unique(index, |k| K::I8(*k)),
            Self::BTreeU16(index) => non_unique(index, |k| K::U16(*k)),
            Self::BTreeI16(index) => non_unique(index, |k| K::I16(*k)),
            Self::BTreeU32(index) => non_unique(index, |k| K::U32(*k)),
            Self::BTreeI32(index) => non_unique(index, |k| K::I32(*k)),
            Self::BTreeU64(index) => non_unique(index, |k| K::U64(*k)),
            Self::BTreeI64(index) => non_unique(index, |k| K::I64(*k)),
            Self::BTreeU128(index) => non_unique(index, |k| K::U128(*k)),
            Self::BTreeI128(index) => non_unique(index, |k| K::I128(*k)),
            Self::BTreeU256(index) => non_unique(index, |k| K::U256(*k)),
            Self::BTreeI256(index) => non_unique(index, |k| K::I256(*k)),
            Self::BTreeF32(index) => non_unique(index, |k| K::F32(*k)),
            Self::BTreeF64(index) => non_unique(index, |k| K::F64(*k)),
            Self::BTreeString(index) => non_unique(index, |k| K::String(BowStr::Borrowed(k))),
            Self::BTreeAV(index) => non_unique(index, |k| K::AV(CowAV::Borrowed(k))),
            Self::BTreeBytesKey8(index) => non_unique(index, |k| K::BytesKey8B(*k)),
            Self::BTreeBytesKey16(index) => non_unique(index, |k| K::BytesKey16(*k)),
            Self::BTreeBytesKey32(index) => non_unique(index, |k| K::BytesKey32(*k)),
            Self::BTreeBytesKey64(index) => non_unique(index, |k| K::BytesKey64(*k)),
            Self::BTreeBytesKey128(index) => non_unique(index, |k| K::BytesKey128(*k)),
            Self::UniqueBTreeBool(index) => unique(index, |k| K::Bool(*k)),
            Self::UniqueBTreeU8(index) => unique(index, |k| K::U8(*k)),
            Self::UniqueBTreeSumTag(index) => unique(index, |k| K::SumTag(*k)),
            Self::UniqueBTreeI8(index) => unique(index, |k| K::I8(*k)),
            Self::UniqueBTreeU16(index) => unique(index, |k| K::U16(*k)),
            Self::UniqueBTreeI16(index) => unique(index, |k| K::I16(*k)),
            Self::UniqueBTreeU32(index) => unique(index, |k| K::U32(*k)),
            Self::UniqueBTreeI32(index) => unique(index, |k| K::I32(*k)),
            Self::UniqueBTreeU64(index) => unique(index, |k| K::U64(*k)),
            Self::UniqueBTreeI64(index) => unique(index, |k| K::I64(*k)),
            Self::UniqueBTreeU128(index) => unique(index, |k| K::U128(*k)),
            Self::UniqueBTreeI128(index) => unique(index, |k| K::I128(*k)),
            Self::UniqueBTreeU256(index) => unique(index, |k| K::U256(*k)),
            Self::UniqueBTreeI256(index) => unique(index, |k| K::I256(*k)),
            Self::UniqueBTreeF32(index) => unique(index, |k| K::F32(*k)),
            Self::UniqueBTreeF64(index) => unique(index, |k| K::F64(*k)),
            Self::UniqueBTreeString(index) => unique(index, |k| K::String(BowStr::Borrowed(k))),
            Self::UniqueBTreeAV(index) => unique(index, |k| K::AV(CowAV::Borrowed(k))),
            Self::UniqueBTreeBytesKey8(index) => unique(index, |k| K::BytesKey8B(*k)),
            Self::UniqueBTreeBytesKey16(index) => unique(index, |k| K::BytesKey16(*k)),
            Self::UniqueBTreeBytesKey32(index) => unique(index, |k| K::BytesKey32(*k)),
            Self::UniqueBTreeBytesKey64(index) => unique(index, |k| K::BytesKey64(*k)),
            Self::UniqueBTreeBytesKey128(index) => unique(index, |k| K::BytesKey128(*k)),
            _ => return None,
        };
        Some(entries)
    }
}

/// A key into a [`TableIndex`].
#[derive(Clone, Debug, PartialEq, Eq, derive_more::From)]
pub struct IndexKey<'a> {
    key: TypedIndexKey<'a>,
}

/// A decoded range scan bound, which may be a point or a range.
#[derive(Debug, PartialEq, Eq, EnumAsInner)]
pub enum PointOrRange<'a> {
    /// A point scan.
    Point(IndexKey<'a>),
    /// A range scan, with the lower and upper bound.
    Range(Bound<IndexKey<'a>>, Bound<IndexKey<'a>>),
    /// The index does not support range scans.
    /// It's (probably) a hash index.
    Unsupported,
}

/// An index on a set of [`ColId`]s of a table.
#[derive(Debug, PartialEq, Eq)]
pub struct TableIndex {
    /// The actual index, specialized for the appropriate key type.
    idx: TypedIndex,
    /// The key type of this index.
    /// This is the projection of the row type to the types of the columns indexed.
    // NOTE(centril): This is accessed in index scan ABIs for decoding, so don't `Box<_>` it.
    key_type: AlgebraicType,

    /// Given a full row, typed at some `ty: ProductType`,
    /// these columns are the ones that this index indexes.
    /// Projecting the `ty` to `self.indexed_columns` yields the index's type `self.key_type`.
    indexed_columns: ColList,
}

impl MemoryUsage for TableIndex {
    fn heap_usage(&self) -> usize {
        let Self {
            idx,
            key_type,
            indexed_columns,
        } = self;
        idx.heap_usage() + key_type.heap_usage() + indexed_columns.heap_usage()
    }
}

static_assert_size!(TableIndex, 96);

impl TableIndex {
    /// Returns a new possibly unique index, with `index_id` for a choice of indexing algorithm.
    pub fn new(
        row_type: &ProductType,
        indexed_columns: ColList,
        index_kind: IndexKind,
        is_unique: bool,
    ) -> Result<Self, InvalidFieldError> {
        let key_type = row_type.project(&indexed_columns)?;
        let typed_index = TypedIndex::new(&key_type, index_kind, is_unique);
        Ok(Self {
            idx: typed_index,
            key_type,
            indexed_columns,
        })
    }

    /// Clones the structure of this index but not the indexed elements,
    /// so the returned index is empty.
    pub fn clone_structure(&self) -> Self {
        let key_type = self.key_type.clone();
        let idx = self.idx.clone_structure();
        let indexed_columns = self.indexed_columns.clone();
        Self {
            idx,
            key_type,
            indexed_columns,
        }
    }

    /// Returns whether this is a unique index or not.
    pub fn is_unique(&self) -> bool {
        self.idx.is_unique()
    }

    /// Returns whether this index supports range queries.
    pub fn is_ranged(&self) -> bool {
        self.idx.is_ranged()
    }

    /// Returns the indexed columns of this index.
    pub fn indexed_columns(&self) -> &ColList {
        &self.indexed_columns
    }

    /// Returns the key type of this index.
    pub fn key_type(&self) -> &AlgebraicType {
        &self.key_type
    }

    /// Recomputes the key type of the index.
    ///
    /// Assumes that `row_type` is layout compatible with the row type
    /// that `self` was constructed with.
    /// The method may panic otherwise.
    pub fn recompute_key_type(&mut self, row_type: &ProductType) {
        self.key_type = row_type
            .project(&self.indexed_columns)
            .expect("new row type should have as many columns as before")
    }

    /// Converts `key` into an [`AlgebraicValue`]
    pub fn key_into_algebraic_value(&self, key: IndexKey<'_>) -> AlgebraicValue {
        key.key.into_algebraic_value(&self.key_type)
    }

    /// Derives a key for this index from `value`.
    ///
    /// Panics if `value` is not consistent with this index's key type.
    #[inline]
    pub fn key_from_algebraic_value<'a>(&self, value: &'a AlgebraicValue) -> IndexKey<'a> {
        TypedIndexKey::from_algebraic_value(&self.key_type, &self.idx, value).into()
    }

    /// Derives bounds from `prefix` and `bounds`
    /// for a ranged index scan on `self`.
    pub fn bounds_from_algbraic_value<'a>(
        &self,
        prefix: &'a ProductValue,
        bounds: &'a impl RangeBounds<AlgebraicValue>,
    ) -> Result<PointOrRange<'a>, ValueDeserializeError> {
        use TypedIndex::*;

        if !self.is_ranged() {
            return Ok(PointOrRange::Unsupported);
        }

        let start = bounds.start_bound();
        let end = bounds.end_bound();
        let prefix_elems = prefix.elements.len().into();

        if let AlgebraicType::Product(key_types) = &self.key_type {
            // Multi-column index case or single-column index on a product field.
            // We can treat the latter as the former
            // and allow e.g., prefix scans within the product field.

            // Split `key_types` into the prefix types, the range type, and the suffix length.
            let (prefix_types, range_type, suffix_len) = Self::split_key_types(prefix_elems, key_types)?;

            macro_rules! bounds_for_bytes_key {
                ($ctor:expr) => {
                    Self::bounds_from_algebraic_value_for_bytes_key(
                        prefix,
                        prefix_types,
                        start,
                        end,
                        range_type,
                        suffix_len,
                        $ctor,
                    )
                };
            }

            match &self.idx {
                BTreeBytesKey8(_) | UniqueBTreeBytesKey8(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey8B),
                BTreeBytesKey16(_) | UniqueBTreeBytesKey16(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey16),
                BTreeBytesKey32(_) | UniqueBTreeBytesKey32(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey32),
                BTreeBytesKey64(_) | UniqueBTreeBytesKey64(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey64),
                BTreeBytesKey128(_) | UniqueBTreeBytesKey128(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey128),
                BTreeAV(_) | UniqueBTreeAV(_) => {
                    // The index is not specialized.
                    // We now have the types,
                    // so proceed to verifying the prefix, and the start/end bounds.
                    // Finally combine all of these to a single bound pair.
                    WithTypespace::empty(prefix_types)
                        .validate_seq_product(ValueDeserializer::from_product_ref(prefix))?;

                    let from_av = |v: AlgebraicValue| TypedIndexKey::AV(v.into()).into();
                    let range_ts = WithTypespace::empty(range_type);
                    let validate = |b| range_ts.validate(ValueDeserializer::from_ref(b));

                    // Is this really a point scan?
                    if let Some(point) = Self::as_point_scan(&start, &end, suffix_len) {
                        validate(point)?;
                        let point = Self::combine_prefix_and_point(prefix.clone(), point.clone());
                        return Ok(PointOrRange::Point(from_av(point)));
                    }

                    // It's not a point scan.
                    let validate_bound = |b: &Bound<_>| transpose_bound(b.map(validate)).map(drop);
                    validate_bound(&start)?;
                    validate_bound(&end)?;
                    let (start, end) =
                        Self::combine_prefix_and_bounds(prefix.clone(), start.cloned(), end.cloned(), suffix_len);
                    Ok(PointOrRange::Range(start.map(from_av), end.map(from_av)))
                }
                idx => unreachable!("index should be BytesKey* or AV, but was {idx:?}"),
            }
        } else {
            Self::bounds_for_single_col(prefix_elems, start, end, |b| Ok(self.key_from_algebraic_value(b)))
        }
    }

    /// Decodes `prefix` ++ `start` and `prefix` ++ `end`
    /// as [`RangeCompatBytesKey`] bounds.
    /// The `suffix_len` is used to determine whether this is a point scan or a range scan.
    fn bounds_from_algebraic_value_for_bytes_key<'de, const N: usize>(
        prefix: &'de ProductValue,
        prefix_types: &[ProductTypeElement],
        start: Bound<&'de AlgebraicValue>,
        end: Bound<&'de AlgebraicValue>,
        range_type: &AlgebraicType,
        suffix_len: usize,
        ctor: impl Copy + FnOnce(RangeCompatBytesKey<N>) -> TypedIndexKey<'de>,
    ) -> Result<PointOrRange<'de>, ValueDeserializeError> {
        Self::bounds_for_bytes_key(
            prefix_types.is_empty(),
            start,
            end,
            suffix_len,
            || RangeCompatBytesKey::from_algebraic_value_prefix(prefix, prefix_types),
            |b| RangeCompatBytesKey::from_algebraic_value_prefix_and_endpoint(prefix, prefix_types, b, range_type),
            ctor,
        )
    }

    /// Derives a key for this index from BSATN-encoded `bytes`.
    ///
    /// Returns an error if `bytes` is not properly encoded for this index's key type.
    #[inline]
    pub fn key_from_bsatn<'de>(&self, bytes: &'de [u8]) -> DecodeResult<IndexKey<'de>> {
        Ok(TypedIndexKey::from_bsatn(&self.idx, &self.key_type, bytes)?.into())
    }

    /// Derives bounds from `prefix`, `rstart`, and `rend`, all encoded in BSATN,
    /// for a ranged index scan on `self`.
    pub fn bounds_from_bsatn<'de>(
        &self,
        mut prefix: &'de [u8],
        prefix_elems: ColId,
        rstart: &'de [u8],
        rend: &'de [u8],
    ) -> DecodeResult<PointOrRange<'de>> {
        use TypedIndex::*;

        if !self.is_ranged() {
            return Ok(PointOrRange::Unsupported);
        }

        if prefix_elems.idx() == 0 && !prefix.is_empty() {
            return Err(DecodeError::custom("a prefix was provided but `prefix_elems = 0`"));
        }

        let read_bound = |mut bytes| {
            let reader = &mut bytes;
            from_reader::<Bound<()>>(reader).map(|b| b.map(|()| *reader))
        };

        // Decode just whether it's inclusive or other bound forms.
        let start = read_bound(rstart)?;
        let end = read_bound(rend)?;

        if let AlgebraicType::Product(key_types) = &self.key_type {
            // Multi-column index case or single-column index on a product field.
            // We can treat the latter as the former
            // and allow e.g., prefix scans within the product field.

            // Split `key_types` into the prefix types, the range type, and the suffix length.
            let (prefix_types, range_type, suffix_len) = Self::split_key_types::<DecodeError>(prefix_elems, key_types)?;

            macro_rules! bounds_for_bytes_key {
                ($ctor:expr) => {
                    Self::bounds_from_bsatn_for_bytes_key(
                        prefix,
                        prefix_types,
                        start,
                        end,
                        range_type,
                        suffix_len,
                        $ctor,
                    )
                };
            }

            match &self.idx {
                BTreeBytesKey8(_) | UniqueBTreeBytesKey8(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey8B),
                BTreeBytesKey16(_) | UniqueBTreeBytesKey16(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey16),
                BTreeBytesKey32(_) | UniqueBTreeBytesKey32(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey32),
                BTreeBytesKey64(_) | UniqueBTreeBytesKey64(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey64),
                BTreeBytesKey128(_) | UniqueBTreeBytesKey128(_) => bounds_for_bytes_key!(TypedIndexKey::BytesKey128),
                BTreeAV(_) | UniqueBTreeAV(_) => {
                    // The index is not specialized.
                    // We now have the types,
                    // so proceed to decoding the prefix, and the start/end bounds.
                    // Finally combine all of these to a single bound pair.
                    let prefix = decode(prefix_types, &mut prefix)?;
                    let from_av = |v: AlgebraicValue| TypedIndexKey::AV(v.into()).into();
                    let decode = |mut b| AlgebraicValue::decode(range_type, &mut b);

                    // Is this really a point scan?
                    if let Some(point) = Self::as_point_scan(&start, &end, suffix_len) {
                        let point = decode(point)?;
                        let point = Self::combine_prefix_and_point(prefix, point);
                        return Ok(PointOrRange::Point(from_av(point)));
                    }

                    // It's not a point scan.
                    let decode_bound = |b: Bound<_>| transpose_bound(b.map(decode));
                    let start = decode_bound(start)?;
                    let end = decode_bound(end)?;
                    let (start, end) = Self::combine_prefix_and_bounds(prefix, start, end, suffix_len);
                    Ok(PointOrRange::Range(start.map(from_av), end.map(from_av)))
                }
                idx => unreachable!("index should be BytesKey* or AV, but was {idx:?}"),
            }
        } else {
            Self::bounds_for_single_col(prefix_elems, start, end, |b| self.key_from_bsatn(b))
        }
    }

    /// Splits `key_types` into a prefix types and range type
    /// and returns how large the suffix after the range type is.
    fn split_key_types<E: de::Error>(
        prefix_elems: ColId,
        key_types: &ProductType,
    ) -> Result<(&[ProductTypeElement], &AlgebraicType, usize), E> {
        // Split into types for the prefix and for the rest.
        let key_types = &*key_types.elements;
        let (prefix_types, rest_types) = key_types
            .split_at_checked(prefix_elems.idx())
            .ok_or_else(|| E::custom("index key type has too few fields compared to prefix"))?;
        // The `rstart` and `rend`s must be typed at `Bound<range_type>`.
        // Extract that type and determine the length of the suffix.
        let Some((range_type, suffix_types)) = rest_types.split_first() else {
            return Err(E::custom(
                "prefix length leaves no room for a range in ranged index scan",
            ));
        };
        let range_type = &range_type.algebraic_type;
        let suffix_len = suffix_types.len();

        Ok((prefix_types, range_type, suffix_len))
    }

    /// Decodes `prefix` ++ `start` and `prefix` ++ `end`
    /// as [`RangeCompatBytesKey`] bounds.
    /// The `suffix_len` is used to determine whether this is a point scan or a range scan.
    fn bounds_from_bsatn_for_bytes_key<'de, const N: usize>(
        prefix: &'de [u8],
        prefix_types: &[ProductTypeElement],
        start: Bound<&'de [u8]>,
        end: Bound<&'de [u8]>,
        range_type: &AlgebraicType,
        suffix_len: usize,
        ctor: impl Copy + FnOnce(RangeCompatBytesKey<N>) -> TypedIndexKey<'de>,
    ) -> DecodeResult<PointOrRange<'de>> {
        Self::bounds_for_bytes_key(
            prefix_types.is_empty(),
            start,
            end,
            suffix_len,
            || RangeCompatBytesKey::from_bsatn_prefix(prefix, prefix_types),
            |b| RangeCompatBytesKey::from_bsatn_prefix_and_endpoint(prefix, prefix_types, b, range_type),
            ctor,
        )
    }

    /// Derives bounds for an index with `RangeCompatByteKey` keys.
    fn bounds_for_bytes_key<'de, E, I: ?Sized + Ord, const N: usize>(
        prefix_is_empty: bool,
        start: Bound<&'de I>,
        end: Bound<&'de I>,
        suffix_len: usize,
        decode_prefix: impl Copy + FnOnce() -> Result<RangeCompatBytesKey<N>, E>,
        decode: impl Copy + FnOnce(&I) -> Result<RangeCompatBytesKey<N>, E>,
        ctor: impl Copy + FnOnce(RangeCompatBytesKey<N>) -> TypedIndexKey<'de>,
    ) -> Result<PointOrRange<'de>, E> {
        let from = |k| ctor(k).into();
        // Is this really a point scan?
        Ok(if let Some(point) = Self::as_point_scan(&start, &end, suffix_len) {
            PointOrRange::Point(from(decode(point)?))
        } else {
            // It's not a point scan.
            let decode_bound = |b: Bound<_>| transpose_bound(b.map(decode));

            // For the start endpoint,
            // it's only necessary to consider the `prefix`.
            // The suffix is implicitly taken care of as a shorter slice is lesser than a longer one.
            // That is, we have e.g., `prefix ++ [] <= prefix ++ suffix`.
            //
            // The exception to this is `Excluded`, where we need to fill with `Max`.
            let start = match decode_bound(start)? {
                Bound::Included(r) => Bound::Included(r),
                Bound::Excluded(r) => Bound::Excluded(r.add_max_suffix()),
                Bound::Unbounded if prefix_is_empty => Bound::Unbounded,
                // We have a prefix, so the start is actually the prefix.
                Bound::Unbounded => Bound::Included(decode_prefix()?),
            };

            // The end endpoint needs "max" as the suffix-filling element,
            // as it imposes the least and acts like `Unbounded`.
            //
            // The exception to this is `Excluded`,
            // where e.g., `[0]..[1]` should not find [1, 2],
            // which it would if "max" was used.
            // Instead, "min" must be used, but it can be omitted, as it's implicit.
            let end = match decode_bound(end)? {
                Bound::Included(r) => Bound::Included(r.add_max_suffix()),
                Bound::Excluded(r) => Bound::Excluded(r),
                // Prefix is empty, and suffix will be `Max`,
                // so simplify `(Max, Max, ...)` to `Unbounded`.
                Bound::Unbounded if prefix_is_empty => Bound::Unbounded,
                Bound::Unbounded => Bound::Included(decode_prefix()?.add_max_suffix()),
            };

            PointOrRange::Range(start.map(from), end.map(from))
        })
    }

    /// Derives bounds for an index scan on a single column index.
    fn bounds_for_single_col<'de, E: de::Error, I: 'de + ?Sized + PartialEq>(
        prefix_elems: ColId,
        start: Bound<&'de I>,
        end: Bound<&'de I>,
        decode: impl Copy + FnOnce(&'de I) -> Result<IndexKey<'de>, E>,
    ) -> Result<PointOrRange<'de>, E> {
        if prefix_elems.idx() != 0 {
            return Err(E::custom("a single column index cannot be prefix scanned"));
        }

        // Single-column index case. We implicitly have a PT of len 1.
        // Is this really a point scan?
        if let Some(point) = Self::as_point_scan(&start, &end, 0) {
            return Ok(PointOrRange::Point(decode(point)?));
        }

        // It's not a point scan.
        let decode = |b: Bound<_>| transpose_bound(b.map(decode));
        Ok(PointOrRange::Range(decode(start)?, decode(end)?))
    }

    /// Returns `start` if there is no suffix and `(start, end)` represents a point bound.
    /// Otherwise, `None` is returned.
    fn as_point_scan<'de, T: ?Sized + PartialEq>(
        start: &Bound<&'de T>,
        end: &Bound<&'de T>,
        suffix_len: usize,
    ) -> Option<&'de T> {
        if let (0, Bound::Included(s), Bound::Included(e)) = (suffix_len, start, end)
            && s == e
        {
            return Some(s);
        }
        None
    }

    /// Combines `prefix` and `point` into a ingle `AlgebraicValue` point.
    fn combine_prefix_and_point(prefix: ProductValue, point: AlgebraicValue) -> AlgebraicValue {
        let mut elems: Vec<_> = prefix.elements.into();
        elems.push(point);
        AlgebraicValue::product(elems)
    }

    /// Combines `prefix` equality constraints with `start` and `end` bounds
    /// filling with `suffix_len` to ensure that the number of fields matches
    /// that of the index type.
    fn combine_prefix_and_bounds(
        prefix: ProductValue,
        start: Bound<AlgebraicValue>,
        end: Bound<AlgebraicValue>,
        suffix_len: usize,
    ) -> (Bound<AlgebraicValue>, Bound<AlgebraicValue>) {
        let prefix_is_empty = prefix.elements.is_empty();
        // Conses value to prefix.
        let cons = |prefix: ProductValue, val| prefix.push(val).into();
        // Concatenate prefix, value, and the most permissive value for the suffix.
        let concat = |prefix: ProductValue, val, fill| {
            let mut vals: Vec<_> = prefix.elements.into();
            vals.reserve(1 + suffix_len);
            vals.push(val);
            vals.extend(iter::repeat_n(fill, suffix_len));
            AlgebraicValue::product(vals)
        };

        // For the start endpoint,
        // the suffix is implicitly taken care of as a shorter slice is lesser than a longer one.
        // That is, we have e.g., `(prefix : val) <= (prefix : val) ++ suffix`.
        //
        // The exception to this is `Excluded`, where we need to fill with `Max`.
        let range_start = match start {
            Bound::Included(r) => Bound::Included(cons(prefix.clone(), r)),
            Bound::Excluded(r) => Bound::Excluded(concat(prefix.clone(), r, AlgebraicValue::Max)),
            // Prefix is empty, and suffix will be `Min`,
            // so simplify `(Min, Min, ...)` to `Unbounded`.
            Bound::Unbounded if prefix_is_empty => Bound::Unbounded,
            Bound::Unbounded => Bound::Included(prefix.clone().into()),
        };
        // The end endpoint needs `Max` as the suffix-filling element,
        // as it imposes the least and acts like `Unbounded`.
        //
        // The exception to this is `Excluded`,
        // where e.g., `[0]..[1]` should not find [1, 2],
        // which it would if `Max` was used.
        // Instead, `Min` must be used, but it can be omitted, as it's implicit.
        let range_end = match end {
            Bound::Included(r) => Bound::Included(concat(prefix, r, AlgebraicValue::Max)),
            Bound::Excluded(r) => Bound::Excluded(cons(prefix, r)),
            // Prefix is empty, and suffix will be `Max`,
            // so simplify `(Max, Max, ...)` to `Unbounded`.
            Bound::Unbounded if prefix_is_empty => Bound::Unbounded,
            Bound::Unbounded => Bound::Included(concat(prefix, AlgebraicValue::Max, AlgebraicValue::Max)),
        };
        (range_start, range_end)
    }

    /// Derives a key for this index from `row_ref`.
    ///
    /// # Safety
    ///
    /// Caller promises that the projection of `row_ref`'s type's
    /// to the indexed column equals the index's key type.
    #[inline]
    pub unsafe fn key_from_row<'a>(&self, row_ref: &'a RowRef<'_>) -> IndexKey<'a> {
        // SAFETY:
        // 1. We're passing the same `ColList` that was provided during construction.
        // 2. Forward caller requirements.
        unsafe { TypedIndexKey::from_row_ref(&self.key_type, &self.idx, &self.indexed_columns, row_ref) }.into()
    }

    /// Projects `row_ref` to the columns of `self`.
    ///
    /// May panic if `row_ref` doesn't belong to the same table as this inex.
    pub fn project_row(&self, row_ref: &RowRef<'_>) -> AlgebraicValue {
        row_ref
            .project(&self.indexed_columns)
            .expect("`row_ref` should belong to the same table as this index")
    }

    /// Inserts `ptr` with the value `row` to this index.
    /// This index will extract the necessary values from `row` based on `self.indexed_columns`.
    ///
    /// Returns `Err(existing_row)` if this insertion would violate a unique constraint.
    ///
    /// # Safety
    ///
    /// Caller promises that projecting the `row_ref`'s type
    /// to the index's columns equals the index's key type.
    /// This is entailed by an index belonging to the table's schema.
    /// It also follows from `row_ref`'s type/layout
    /// being the same as passed in on `self`'s construction.
    pub unsafe fn check_and_insert(&mut self, row_ref: &RowRef<'_>) -> Result<(), RowPointer> {
        // SAFETY: Forward the caller's proof obligation.
        let key = unsafe { self.key_from_row(row_ref).key };
        self.idx.insert(key, row_ref.pointer())
    }

    /// Deletes `row_ref` with its indexed value `row_ref.project(&self.indexed_columns)` from this index.
    ///
    /// Returns whether `ptr` was present.
    ///
    /// # Safety
    ///
    /// Caller promises that projecting the `row_ref`'s type
    /// to the index's columns equals the index's key type.
    /// This is entailed by an index belonging to the table's schema.
    /// It also follows from `row_ref`'s type/layout
    /// being the same as passed in on `self`'s construction.
    pub unsafe fn delete(&mut self, row_ref: &RowRef<'_>) -> bool {
        // SAFETY: Forward the caller's proof obligation.
        let key = unsafe { self.key_from_row(row_ref).key };
        self.idx.delete(&key.borrowed(), row_ref.pointer())
    }

    /// Returns whether `value` is in this index.
    pub fn contains_any(&self, value: &AlgebraicValue) -> bool {
        let key = self.key_from_algebraic_value(value);
        self.seek_point(&key).next().is_some()
    }

    /// Returns the number of rows associated with this `value`.
    /// Returns `None` if 0.
    /// Returns `Some(1)` if the index is unique.
    pub fn count(&self, value: &AlgebraicValue) -> Option<usize> {
        let key = self.key_from_algebraic_value(value);
        match self.seek_point(&key).count() {
            0 => None,
            n => Some(n),
        }
    }

    /// Returns an iterator that yields all the `RowPointer`s for the given `key`.
    #[inline]
    pub fn seek_point(&self, key: &IndexKey<'_>) -> TableIndexPointIter<'_> {
        let iter = self.idx.seek_point(&key.key);
        TableIndexPointIter { iter }
    }

    /// Returns an iterator that yields all the `RowPointer`s in the index.
    ///
    /// The order in which the rows are yielded
    /// depends on the underlying index algorithm.
    /// For example, while btree and direct indices yield in key-sorted order,
    /// hash indices provide a non-deterministic order.
    /// As such, it's best not to rely on the order at all.
    pub fn iter(&self) -> TableIndexIter<'_> {
        TableIndexIter { iter: self.idx.iter() }
    }

    /// Returns every `(key, row pointer)` entry of a B-tree index,
    /// ordered by key, then by row pointer, with keys typed at [`Self::key_type`].
    ///
    /// Returns `None` for hash and direct indices, which have no key order to persist.
    pub fn iter_entries(&self) -> Option<impl Iterator<Item = (AlgebraicValue, RowPointer)> + '_> {
        let key_type = &self.key_type;
        let entries = self.idx.iter_with_keys()?;
        Some(entries.map(move |(key, ptr)| (key.into_algebraic_value(key_type), ptr)))
    }

    /// Returns an iterator over the [TableIndex],
    /// that yields all the `RowPointer`s,
    /// that fall within the specified `range`,
    /// if the index is [`RangedIndex`].
    pub fn seek_range<'a>(
        &self,
        range: &impl RangeBounds<IndexKey<'a>>,
    ) -> IndexSeekRangeResult<TableIndexRangeIter<'_>> {
        let start = range.start_bound().map(|v| &v.key);
        let end = range.end_bound().map(|v| &v.key);
        let range = (start, end);
        let iter = self.idx.seek_range(&range)?;
        Ok(TableIndexRangeIter { iter })
    }

    /// Extends [`TableIndex`] with `rows`.
    ///
    /// Returns the first unique constraint violation caused when adding this index, if any.
    ///
    /// # Safety
    ///
    /// Caller promises that projecting any of the `row_ref`'s type
    /// to the index's columns equals the index's key type.
    /// This is entailed by an index belonging to the table's schema.
    /// It also follows from `row_ref`'s type/layout
    /// being the same as passed in on `self`'s construction.
    pub unsafe fn build_from_rows<'table>(
        &mut self,
        rows: impl IntoIterator<Item = Result<RowRef<'table>, TableError>>,
    ) -> Result<Result<(), RowPointer>, TableError> {
        for row_ref in rows {
            let row_ref = row_ref?;
            // SAFETY: Forward caller proof obligation.
            if let Err(row_ptr) = unsafe { self.check_and_insert(&row_ref) } {
                return Ok(Err(row_ptr));
            }
        }
        Ok(Ok(()))
    }

    /// Returns an error with the first unique constraint violation that
    /// would occur if `self` and `other` were to be merged.
    ///
    /// The closure `ignore` indicates whether a row in `self` should be ignored.
    pub fn can_merge(&self, other: &Self, ignore: impl Fn(&RowPointer) -> bool) -> Result<(), RowPointer> {
        use TypedIndex::*;
        match (&self.idx, &other.idx) {
            // For non-unique indices, it's always possible to merge.
            (BTreeBool(_), BTreeBool(_))
            | (BTreeU8(_), BTreeU8(_))
            | (BTreeSumTag(_), BTreeSumTag(_))
            | (BTreeI8(_), BTreeI8(_))
            | (BTreeU16(_), BTreeU16(_))
            | (BTreeI16(_), BTreeI16(_))
            | (BTreeU32(_), BTreeU32(_))
            | (BTreeI32(_), BTreeI32(_))
            | (BTreeU64(_), BTreeU64(_))
            | (BTreeI64(_), BTreeI64(_))
            | (BTreeU128(_), BTreeU128(_))
            | (BTreeI128(_), BTreeI128(_))
            | (BTreeU256(_), BTreeU256(_))
            | (BTreeI256(_), BTreeI256(_))
            | (BTreeF32(_), BTreeF32(_))
            | (BTreeF64(_), BTreeF64(_))
            | (BTreeString(_), BTreeString(_))
            | (BTreeAV(_), BTreeAV(_))
            | (BTreeBytesKey8(_), BTreeBytesKey8(_))
            | (BTreeBytesKey16(_), BTreeBytesKey16(_))
            | (BTreeBytesKey32(_), BTreeBytesKey32(_))
            | (BTreeBytesKey64(_), BTreeBytesKey64(_))
            | (BTreeBytesKey128(_), BTreeBytesKey128(_))
            | (HashBool(_), HashBool(_))
            | (HashU8(_), HashU8(_))
            | (HashSumTag(_), HashSumTag(_))
            | (HashI8(_), HashI8(_))
            | (HashU16(_), HashU16(_))
            | (HashI16(_), HashI16(_))
            | (HashU32(_), HashU32(_))
            | (HashI32(_), HashI32(_))
            | (HashU64(_), HashU64(_))
            | (HashI64(_), HashI64(_))
            | (HashU128(_), HashU128(_))
            | (HashI128(_), HashI128(_))
            | (HashU256(_), HashU256(_))
            | (HashI256(_), HashI256(_))
            | (HashF32(_), HashF32(_))
            | (HashF64(_), HashF64(_))
            | (HashString(_), HashString(_))
            | (HashAV(_), HashAV(_))
            | (HashBytesKey8(_), HashBytesKey8(_))
            | (HashBytesKey24(_), HashBytesKey24(_))
            | (HashBytesKey56(_), HashBytesKey56(_))
            | (HashBytesKey120(_), HashBytesKey120(_)) => Ok(()),
            // For unique indices, we'll need to see if everything in `other` can be added to `idx`.
            (UniqueBTreeBool(idx), UniqueBTreeBool(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU8(idx), UniqueBTreeU8(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeSumTag(idx), UniqueBTreeSumTag(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI8(idx), UniqueBTreeI8(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU16(idx), UniqueBTreeU16(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI16(idx), UniqueBTreeI16(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU32(idx), UniqueBTreeU32(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI32(idx), UniqueBTreeI32(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU64(idx), UniqueBTreeU64(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI64(idx), UniqueBTreeI64(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU128(idx), UniqueBTreeU128(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI128(idx), UniqueBTreeI128(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeU256(idx), UniqueBTreeU256(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeI256(idx), UniqueBTreeI256(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeF32(idx), UniqueBTreeF32(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeF64(idx), UniqueBTreeF64(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeString(idx), UniqueBTreeString(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeAV(idx), UniqueBTreeAV(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeBytesKey8(idx), UniqueBTreeBytesKey8(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeBytesKey16(idx), UniqueBTreeBytesKey16(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeBytesKey32(idx), UniqueBTreeBytesKey32(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeBytesKey64(idx), UniqueBTreeBytesKey64(other)) => idx.can_merge(other, ignore),
            (UniqueBTreeBytesKey128(idx), UniqueBTreeBytesKey128(other)) => idx.can_merge(other, ignore),
            (UniqueHashBool(idx), UniqueHashBool(other)) => idx.can_merge(other, ignore),
            (UniqueHashU8(idx), UniqueHashU8(other)) => idx.can_merge(other, ignore),
            (UniqueHashSumTag(idx), UniqueHashSumTag(other)) => idx.can_merge(other, ignore),
            (UniqueHashI8(idx), UniqueHashI8(other)) => idx.can_merge(other, ignore),
            (UniqueHashU16(idx), UniqueHashU16(other)) => idx.can_merge(other, ignore),
            (UniqueHashI16(idx), UniqueHashI16(other)) => idx.can_merge(other, ignore),
            (UniqueHashU32(idx), UniqueHashU32(other)) => idx.can_merge(other, ignore),
            (UniqueHashI32(idx), UniqueHashI32(other)) => idx.can_merge(other, ignore),
            (UniqueHashU64(idx), UniqueHashU64(other)) => idx.can_merge(other, ignore),
            (UniqueHashI64(idx), UniqueHashI64(other)) => idx.can_merge(other, ignore),
            (UniqueHashU128(idx), UniqueHashU128(other)) => idx.can_merge(other, ignore),
            (UniqueHashI128(idx), UniqueHashI128(other)) => idx.can_merge(other, ignore),
            (UniqueHashU256(idx), UniqueHashU256(other)) => idx.can_merge(other, ignore),
            (UniqueHashI256(idx), UniqueHashI256(other)) => idx.can_merge(other, ignore),
            (UniqueHashF32(idx), UniqueHashF32(other)) => idx.can_merge(other, ignore),
            (UniqueHashF64(idx), UniqueHashF64(other)) => idx.can_merge(other, ignore),
            (UniqueHashString(idx), UniqueHashString(other)) => idx.can_merge(other, ignore),
            (UniqueHashAV(idx), UniqueHashAV(other)) => idx.can_merge(other, ignore),
            (UniqueHashBytesKey8(idx), UniqueHashBytesKey8(other)) => idx.can_merge(other, ignore),
            (UniqueHashBytesKey24(idx), UniqueHashBytesKey24(other)) => idx.can_merge(other, ignore),
            (UniqueHashBytesKey56(idx), UniqueHashBytesKey56(other)) => idx.can_merge(other, ignore),
            (UniqueHashBytesKey120(idx), UniqueHashBytesKey120(other)) => idx.can_merge(other, ignore),
            (UniqueDirectU8(idx), UniqueDirectU8(other)) => idx.can_merge(other, ignore),
            (UniqueDirectSumTag(idx), UniqueDirectSumTag(other)) => idx.can_merge(other, ignore),
            (UniqueDirectU16(idx), UniqueDirectU16(other)) => idx.can_merge(other, ignore),
            (UniqueDirectU32(idx), UniqueDirectU32(other)) => idx.can_merge(other, ignore),
            (UniqueDirectU64(idx), UniqueDirectU64(other)) => idx.can_merge(other, ignore),

            _ => unreachable!("non-matching index kinds"),
        }
    }

    /// Convert this non-unique index to a unique index in place.
    ///
    /// Returns `Ok(())` if the index was already unique or was successfully converted.
    /// Returns `Err(ptr)` where `ptr` witnesses a duplicate key, leaving `self` unchanged.
    pub fn make_unique(&mut self) -> Result<(), RowPointer> {
        self.idx.make_unique()
    }

    /// Convert this unique index back to a non-unique index in place.
    ///
    /// No-op for already non-unique or direct indices.
    pub fn make_non_unique(&mut self) {
        self.idx.make_non_unique()
    }

    /// Returns all duplicate keys (count > 1) in this index,
    /// with keys converted to [`AlgebraicValue`] via the index's key type.
    /// Returns an empty vec for unique indices.
    pub fn iter_duplicates(&self) -> Vec<(AlgebraicValue, usize)> {
        self.idx.iter_duplicates(&self.key_type)
    }

    /// Deletes all entries from the index, leaving it empty.
    ///
    /// When inserting a newly-created index into the committed state,
    /// we clear the tx state's index and insert it,
    /// rather than constructing a new `TableIndex`.
    pub fn clear(&mut self) {
        self.idx.clear();
    }

    /// The number of unique keys in this index.
    pub fn num_keys(&self) -> usize {
        self.idx.num_keys()
    }

    /// The number of rows stored in this index.
    ///
    /// Note that, for non-unique indexes, this may be larger than [`Self::num_keys`].
    ///
    /// This method runs in constant time.
    pub fn num_rows(&self) -> u64 {
        self.idx.num_rows() as u64
    }

    /// The number of bytes stored in keys in this index.
    ///
    /// For non-unique indexes, duplicate keys are counted once for each row that refers to them,
    /// even though the internal storage may deduplicate them as an optimization.
    ///
    /// This method runs in constant time.
    ///
    /// See the [`KeySize`] trait for more details on how this method computes its result.
    pub fn num_key_bytes(&self) -> u64 {
        self.idx.num_key_bytes()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::table::test::table;
    use crate::table::Table;
    use crate::tiered::BlobSet;
    use core::cmp::Ordering;
    use core::ops::Bound::*;
    use core::slice;
    use decorum::Total;
    use proptest::array::uniform;
    use proptest::prelude::*;
    use proptest::{
        collection::{hash_set, vec},
        test_runner::TestCaseResult,
    };
    use spacetimedb_data_structures::map::HashMap;
    use spacetimedb_lib::bsatn::to_vec;
    use spacetimedb_lib::ProductTypeElement;
    use spacetimedb_primitives::{ColId, IndexId};
    use spacetimedb_sats::algebraic_value::Packed;
    use spacetimedb_sats::proptest::{
        gen_with, generate_algebraic_type, generate_algebraic_value, generate_primitive_algebraic_type,
        generate_typed_value,
    };
    use spacetimedb_sats::{
        product,
        proptest::{generate_product_value, generate_row_type},
        AlgebraicType, ProductType, ProductValue,
    };

    fn gen_cols(ty_len: usize) -> impl Strategy<Value = ColList> {
        vec((0..ty_len as u16).prop_map_into::<ColId>(), 1..=ty_len)
            .prop_map(|cols| cols.into_iter().collect::<ColList>())
    }

    fn gen_row_and_cols() -> impl Strategy<Value = (ProductType, ColList, ProductValue)> {
        generate_row_type(1..16).prop_flat_map(|ty| {
            (
                Just(ty.clone()),
                gen_cols(ty.elements.len()),
                generate_product_value(ty),
            )
        })
    }

    impl IndexKind {
        /// Returns a strategy generating a ranged index kind.
        fn gen_for_ranged() -> impl Strategy<Value = Self> {
            any::<bool>().prop_map(|is_direct| if is_direct { Self::Direct } else { Self::BTree })
        }
    }

    fn setup(ty: ProductType) -> (Table, BlobSet) {
        (table(ty), BlobSet::new_for_test())
    }

    fn new_index(row_type: &ProductType, cols: &ColList, is_unique: bool, kind: IndexKind) -> TableIndex {
        TableIndex::new(row_type, cols.clone(), kind, is_unique).unwrap()
    }

    /// Extracts from `row` the relevant column values according to what columns are indexed.
    fn get_fields(cols: &ColList, row: &ProductValue) -> AlgebraicValue {
        row.project(cols).unwrap()
    }

    /// Returns whether indexing `row` again would violate a unique constraint, if any.
    fn violates_unique_constraint(index: &TableIndex, cols: &ColList, row: &ProductValue) -> bool {
        !index.is_unique() || index.contains_any(&get_fields(cols, row))
    }

    /// Returns an iterator over the rows that would violate the unique constraint of this index,
    /// if `row` were inserted,
    /// or `None`, if this index doesn't have a unique constraint.
    fn get_rows_that_violate_unique_constraint<'a>(
        index: &'a TableIndex,
        row: &'a AlgebraicValue,
    ) -> Option<TableIndexPointIter<'a>> {
        index
            .is_unique()
            .then(|| index.seek_point(&index.key_from_algebraic_value(row)))
    }

    fn successor_of_primitive(av: &AlgebraicValue) -> Option<AlgebraicValue> {
        use AlgebraicValue::*;
        match av {
            Min | Max | Sum(_) | Product(_) | Array(_) | String(_) => unimplemented!(),

            Bool(false) => Some(Bool(true)),
            Bool(true) => None,
            I8(x) => x.checked_add(1).map(I8),
            U8(x) => x.checked_add(1).map(U8),
            I16(x) => x.checked_add(1).map(I16),
            U16(x) => x.checked_add(1).map(U16),
            I32(x) => x.checked_add(1).map(I32),
            U32(x) => x.checked_add(1).map(U32),
            I64(x) => x.checked_add(1).map(I64),
            U64(x) => x.checked_add(1).map(U64),
            I128(x) => x.0.checked_add(1).map(Packed).map(I128),
            U128(x) => x.0.checked_add(1).map(Packed).map(U128),
            I256(x) => x.checked_add(1.into()).map(Box::new).map(I256),
            U256(x) => x.checked_add(1u8.into()).map(Box::new).map(U256),
            F32(x) => Some(F32(Total::from_inner(x.into_inner().next_up()))),
            F64(x) => Some(F64(Total::from_inner(x.into_inner().next_up()))),
        }
    }

    fn gen_primitive_ty_and_val() -> impl Strategy<Value = (AlgebraicType, AlgebraicValue)> {
        generate_primitive_algebraic_type().prop_flat_map(|ty| (Just(ty.clone()), generate_algebraic_value(ty)))
    }

    fn seek_range<'a>(
        index: &'a TableIndex,
        prefix: &[AlgebraicValue],
        bounds: &impl RangeBounds<AlgebraicValue>,
    ) -> IndexSeekRangeResult<TableIndexRangeIter<'a>> {
        // Derive the index keys via BSATN.
        let prefix = ProductValue::from(prefix.to_vec());
        let prefix_bsatn = to_vec(&prefix).unwrap();
        let rstart = to_vec(&bounds.start_bound()).unwrap();
        let rend = to_vec(&bounds.end_bound()).unwrap();
        let por_bsatn = index
            .bounds_from_bsatn(&prefix_bsatn, prefix.elements.len().into(), &rstart, &rend)
            .unwrap();

        // Derive the index keys via `bounds_from_bsatn`.
        let por_av = index.bounds_from_algbraic_value(&prefix, bounds).unwrap();

        // Check that we get the same key when derived via BSATN as via AV.
        assert_eq!(por_bsatn, por_av);

        let (start, end) = match por_bsatn {
            PointOrRange::Point(index_key) => {
                let key = Included(index_key);
                (key.clone(), key)
            }
            PointOrRange::Range(start, end) => (start, end),
            PointOrRange::Unsupported => return Err(IndexCannotSeekRange),
        };

        index.seek_range(&(start, end))
    }

    fn seek_point<'a>(index: &'a TableIndex, point: &AlgebraicValue) -> TableIndexPointIter<'a> {
        let key = index.key_from_algebraic_value(point);

        // Verify that we get the same key back via BSATN as well.
        let point_bsatn = to_vec(point).unwrap();
        let key_bsatn = index.key_from_bsatn(&point_bsatn).unwrap();
        assert_eq!(key, key_bsatn);

        index.seek_point(&key)
    }

    fn find_start_mid_end<T: Ord>(a: T, b: T, c: T) -> (T, T, T) {
        use Ordering::*;
        match (a.cmp(&b), b.cmp(&c)) {
            (Less | Equal, Less | Equal) => (a, b, c),
            (Less, Greater) => match a.cmp(&c) {
                Less | Equal => (a, c, b),
                Greater => (c, a, b),
            },
            (Greater, Less) => match a.cmp(&c) {
                Less | Equal => (b, a, c),
                Greater => (b, c, a),
            },
            (Greater | Equal, Greater | Equal) => (c, b, a),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { max_shrink_iters: 0x10000000, ..Default::default() })]

        #[test]
        fn iter_entries_yields_every_entry_in_key_then_row_order(
            (ty, cols, rows) in generate_row_type(1..8).prop_flat_map(|ty| {
                let len = ty.elements.len();
                (Just(ty.clone()), gen_cols(len), vec(generate_product_value(ty), 0..32))
            }),
            is_unique: bool,
        ) {
            let mut index = new_index(&ty, &cols, is_unique, IndexKind::BTree);
            let (mut table, blob_store) = setup(ty);

            let mut expected = Vec::new();
            for row in &rows {
                // Duplicate rows and unique-key violations are skipped, not indexed.
                let Ok((_, row_ref)) = table.insert(&blob_store, row) else { continue };
                // SAFETY: `row_ref` has the same type as was passed in when constructing `index`.
                if unsafe { index.check_and_insert(&row_ref) }.is_ok() {
                    expected.push((get_fields(&cols, row), row_ref.pointer()));
                }
            }
            expected.sort_by(|(a_key, a_ptr), (b_key, b_ptr)| a_key.cmp(b_key).then(a_ptr.0.cmp(&b_ptr.0)));

            let entries = index.iter_entries().expect("B-tree indices have entries").collect::<Vec<_>>();
            prop_assert_eq!(entries, expected);
        }

        #[test]
        fn hash_index_has_no_entries((ty, cols, _pv) in gen_row_and_cols(), is_unique: bool) {
            let index = TableIndex::new(&ty, cols, IndexKind::Hash, is_unique).unwrap();
            prop_assert!(index.iter_entries().is_none());
        }

        #[test]
        fn hash_index_cannot_seek_range((ty, cols, pv) in gen_row_and_cols(), is_unique: bool) {
            let index = TableIndex::new(&ty, cols.clone(), IndexKind::Hash, is_unique).unwrap();

            let key = pv.project(&cols).unwrap();
            assert_eq!(seek_range(&index, &[], &(key.clone()..=key)).unwrap_err(), IndexCannotSeekRange);
        }

        #[test]
        fn remove_nonexistent_noop((ty, cols, pv) in gen_row_and_cols(), kind: IndexKind, is_unique: bool) {
            let mut index = new_index(&ty, &cols, is_unique, kind);
            let (mut table, blob_store) = setup(ty);
            let row_ref = table.insert(&blob_store, &pv).unwrap().1;
            prop_assert_eq!(unsafe { index.delete(&row_ref) }, false);
            prop_assert!(index.idx.is_empty());
            prop_assert_eq!(index.num_keys(), 0);
            prop_assert_eq!(index.num_key_bytes(), 0);
            prop_assert_eq!(index.num_rows(), 0);
        }

        #[test]
        fn insert_delete_noop((ty, cols, pv) in gen_row_and_cols(), kind: IndexKind, is_unique: bool) {
            let mut index = new_index(&ty, &cols, is_unique, kind);
            let (mut table, blob_store) = setup(ty);
            let row_ref = table.insert(&blob_store, &pv).unwrap().1;
            let value = get_fields(&cols, &pv);

            prop_assert_eq!(index.num_keys(), 0);
            prop_assert_eq!(index.num_rows(), 0);
            prop_assert_eq!(index.contains_any(&value), false);

            prop_assert_eq!(unsafe { index.check_and_insert(&row_ref) }, Ok(()));
            prop_assert_eq!(index.num_keys(), 1);
            prop_assert_eq!(index.num_rows(), 1);
            prop_assert_eq!(index.contains_any(&value), true);

            prop_assert_eq!(unsafe { index.delete(&row_ref) }, true);
            prop_assert_eq!(index.num_keys(), 0);
            prop_assert_eq!(index.num_rows(), 0);
            prop_assert_eq!(index.contains_any(&value), false);
        }

        #[test]
        fn non_unique_allows_key_twice(
            (ty, cols, key) in gen_row_and_cols(),
            kind: IndexKind,
            vals in hash_set(any::<i32>(), 1..10)
        ) {
            // Add a field to `ty` so we can use the same key more than once.
            let mut ty = Vec::from(ty.elements);
            ty.push(ProductTypeElement::new_named(AlgebraicType::I32, "extra"));
            let ty = ProductType::from(ty.into_boxed_slice());

            let mut index = new_index(&ty, &cols, false, kind);
            let (mut table, blob_store) = setup(ty);

            let num_vals = vals.len();
            for val in vals {
                let mut key = Vec::from(key.clone().elements);
                key.push(val.into());
                let key = ProductValue::from(key);

                let row_ref = table.insert(&blob_store, &key).unwrap().1;

                // SAFETY: `row_ref` has the same type as was passed in when constructing `index`.
                prop_assert_eq!(unsafe { index.check_and_insert(&row_ref) }, Ok(()));
            }

            assert_eq!(index.num_keys(), 1);
            assert_eq!(index.num_rows() as usize, num_vals);
        }

        #[test]
        fn insert_again_violates_unique_constraint((ty, cols, pv) in gen_row_and_cols(), kind: IndexKind) {
            let mut index = new_index(&ty, &cols, true, kind);
            let (mut table, blob_store) = setup(ty);
            let row_ref = table.insert(&blob_store, &pv).unwrap().1;
            let value = get_fields(&cols, &pv);

            // Nothing in the index yet.
            prop_assert_eq!(index.num_rows(), 0);
            prop_assert_eq!(violates_unique_constraint(&index, &cols, &pv), false);
            prop_assert_eq!(
                get_rows_that_violate_unique_constraint(&index, &value).unwrap().collect::<Vec<_>>(),
                []
            );

            // Insert.
            // SAFETY: `row_ref` has the same type as was passed in when constructing `index`.
            prop_assert_eq!(unsafe { index.check_and_insert(&row_ref) }, Ok(()));

            // Inserting again would be a problem.
            prop_assert_eq!(index.num_keys(), 1);
            prop_assert_eq!(index.num_rows(), 1);
            prop_assert_eq!(violates_unique_constraint(&index, &cols, &pv), true);
            prop_assert_eq!(
                get_rows_that_violate_unique_constraint(&index, &value).unwrap().collect::<Vec<_>>(),
                [row_ref.pointer()]
            );
            // SAFETY: `row_ref` has the same type as was passed in when constructing `index`.
            prop_assert_eq!(unsafe { index.check_and_insert(&row_ref) }, Err(row_ref.pointer()));
            prop_assert_eq!(index.num_keys(), 1);
            prop_assert_eq!(index.num_rows(), 1);
        }

        #[test]
        fn seek_various_ranges(needle in 1..u64::MAX, is_unique: bool, kind in IndexKind::gen_for_ranged()) {
            use AlgebraicValue::U64 as V;

            let cols = 0.into();
            let ty = ProductType::from_iter([AlgebraicType::U64]);
            let mut index = new_index(&ty, &cols, is_unique, kind);
            let (mut table, blob_store) = setup(ty);

            let prev = needle - 1;
            let next = needle + 1;
            let range = prev..=next;

            let mut val_to_ptr = HashMap::default();

            // Insert `prev`, `needle`, and `next`.
            for x in range.clone() {
                let row = product![x];
                let row_ref = table.insert(&blob_store, &row).unwrap().1;
                val_to_ptr.insert(x, row_ref.pointer());
                // SAFETY: `row_ref` has the same type as was passed in when constructing `index`.
                prop_assert_eq!(unsafe { index.check_and_insert(&row_ref) }, Ok(()));
            }

            assert_eq!(index.num_keys(), 3);
            assert_eq!(index.num_rows(), 3);
            assert_eq!(index.num_key_bytes() as usize, 3 * size_of::<u64>());

            fn test_seek(index: &TableIndex, val_to_ptr: &HashMap<u64, RowPointer>, range: impl RangeBounds<AlgebraicValue>, expect: impl IntoIterator<Item = u64>) -> TestCaseResult {
                check_seek(seek_range(index, &[], &range).unwrap().collect(), val_to_ptr, expect)
            }
            fn test_seek_point(index: &TableIndex, val_to_ptr: &HashMap<u64, RowPointer>, point: &AlgebraicValue, expect: impl IntoIterator<Item = u64>) -> TestCaseResult {
                check_seek(seek_point(index, point).collect(), val_to_ptr, expect)
            }

            fn check_seek(mut ptrs_in_index: Vec<RowPointer>, val_to_ptr: &HashMap<u64, RowPointer>, expect: impl IntoIterator<Item = u64>) -> TestCaseResult {
                ptrs_in_index.sort();
                let mut expected_ptrs = expect.into_iter().map(|expected| val_to_ptr.get(&expected).unwrap()).copied().collect::<Vec<_>>();
                expected_ptrs.sort();
                prop_assert_eq!(
                    ptrs_in_index,
                    expected_ptrs
                );
                Ok(())
            }

            // Test point ranges.
            for x in range.clone() {
                test_seek(&index, &val_to_ptr, V(x), [x])?;
                check_seek(index.seek_point(&index.key_from_algebraic_value(&V(x))).collect(), &val_to_ptr, [x])?;
            }

            // Test `..` (`RangeFull`).
            test_seek(&index, &val_to_ptr, .., [prev, needle, next])?;

            // Test `x..` (`RangeFrom`).
            test_seek(&index, &val_to_ptr, V(prev).., [prev, needle, next])?;
            test_seek(&index, &val_to_ptr, V(needle).., [needle, next])?;
            test_seek(&index, &val_to_ptr, V(next).., [next])?;

            // Test `..x` (`RangeTo`).
            test_seek(&index, &val_to_ptr, ..V(prev), [])?;
            test_seek(&index, &val_to_ptr, ..V(needle), [prev])?;
            test_seek(&index, &val_to_ptr, ..V(next), [prev, needle])?;

            // Test `..=x` (`RangeToInclusive`).
            test_seek(&index, &val_to_ptr, ..=V(prev), [prev])?;
            test_seek(&index, &val_to_ptr, ..=V(needle), [prev, needle])?;
            test_seek(&index, &val_to_ptr, ..=V(next), [prev, needle, next])?;

            // Test `x..y` (`Range`).
            test_seek(&index, &val_to_ptr, V(prev)..V(prev), [])?;
            test_seek(&index, &val_to_ptr, V(prev)..V(needle), [prev])?;
            test_seek(&index, &val_to_ptr, V(prev)..V(next), [prev, needle])?;
            test_seek(&index, &val_to_ptr, V(needle)..V(next), [needle])?;

            // Test `x..=y` (`RangeInclusive`).
            test_seek(&index, &val_to_ptr, V(prev)..=V(prev), [prev])?;
            test_seek_point(&index, &val_to_ptr, &V(prev), [prev])?;
            test_seek(&index, &val_to_ptr, V(prev)..=V(needle), [prev, needle])?;
            test_seek(&index, &val_to_ptr, V(prev)..=V(next), [prev, needle, next])?;
            test_seek(&index, &val_to_ptr, V(needle)..=V(next), [needle, next])?;
            test_seek(&index, &val_to_ptr, V(next)..=V(next), [next])?;
            test_seek_point(&index, &val_to_ptr, &V(next), [next])?;

            // Test `(x, y]` (Exclusive start, inclusive end).
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Included(V(prev))), [])?;
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Included(V(needle))), [needle])?;
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Included(V(next))), [needle, next])?;

            // Test `(x, inf]` (Exclusive start, unbounded end).
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Unbounded), [needle, next])?;
            test_seek(&index, &val_to_ptr, (Excluded(V(needle)), Unbounded), [next])?;
            test_seek(&index, &val_to_ptr, (Excluded(V(next)), Unbounded), [])?;

            // Test `(x, y)` (Exclusive start, exclusive end).
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Excluded(V(needle))), [])?;
            test_seek(&index, &val_to_ptr, (Excluded(V(prev)), Excluded(V(next))), [needle])?;
        }

        #[test]
        fn empty_range_scans_dont_panic((ty, val) in gen_primitive_ty_and_val(), is_unique: bool, kind in IndexKind::gen_for_ranged()) {
            let succ = successor_of_primitive(&val);
            prop_assume!(succ.is_some());
            let succ = succ.unwrap();

            // Construct the index.
            let row_ty = ProductType::from([ty.clone()]);
            let mut index = new_index(&row_ty, &[0].into(), is_unique, kind);

            // Construct the table and add `val` as a row.
            let (mut table, blob_store) = setup(row_ty);
            let pv = product![val.clone()];
            let row_ref = table.insert(&blob_store, &pv).unwrap().1;

            // Add the row to the index.
            assert_eq!(index.num_keys(), 0);
            assert_eq!(index.num_rows(), 0);
            assert_eq!(index.num_key_bytes(), 0);
            unsafe { index.check_and_insert(&row_ref).unwrap(); }
            assert_eq!(index.num_keys(), 1);
            assert_eq!(index.num_rows(), 1);

            // Seek the empty ranges.
            let rows = seek_range(&index, &[], &(&succ..&val)).unwrap().collect::<Vec<_>>();
            assert_eq!(rows, []);
            let rows = seek_range(&index, &[], &(&succ..=&val)).unwrap().collect::<Vec<_>>();
            assert_eq!(rows, []);
            let rows = seek_range(&index, &[], &(Excluded(&succ), Included(&val))).unwrap().collect::<Vec<_>>();
            assert_eq!(rows, []);
            let rows = seek_range(&index, &[], &(Excluded(&succ), Excluded(&val))).unwrap().collect::<Vec<_>>();
            assert_eq!(rows, []);
            let rows = seek_range(&index, &[], &(Excluded(&val), Excluded(&val))).unwrap().collect::<Vec<_>>();
            assert_eq!(rows, []);
        }

        #[test]
        fn multi_col_range_scans_work(
            is_unique: bool,
            index_kind in IndexKind::gen_for_ranged(),
            (prefix_ty, prefix_val) in generate_typed_value(),
            (middle_ty, [start, middle, end]) in gen_with(generate_algebraic_type(), |ty| uniform(generate_algebraic_value(ty))),
            (suffix_ty, suffix_val) in generate_typed_value(),
        ) {
            // Make the product type.
            let ty = ProductType::from([prefix_ty, middle_ty, suffix_ty]);
            let index = new_index(&ty, &[0, 1, 2].into(), is_unique, index_kind);

            // Find the actual start, middle, and end.
            let (start, middle, end) = find_start_mid_end(start, middle, end);
            let row = product![prefix_val.clone(), middle.clone(), suffix_val.clone()];

            // Make a table, add the index, and insert the row.
            let (mut table, blob_store) = setup(ty);
            unsafe { table.add_index(IndexId::SENTINEL, index) };
            let (_, row_ref) = table.insert(&blob_store, &row).unwrap();
            let row_ptr = row_ref.pointer();
            let index = table.get_index_by_id(IndexId::SENTINEL).unwrap();

            // Test sanity of various bounds.
            let seek = |start, end| {
                let iter = seek_range(index, slice::from_ref(&prefix_val), &(start, end));
                iter.unwrap().collect::<Vec<_>>()
            };
            use Bound::*;
            // An unbounded range on both ends will find the row.
            prop_assert_eq!(seek(Unbounded::<AlgebraicValue>, Unbounded), [row_ptr]);
            // Including middle as the start/end should find the row.
            prop_assert_eq!(seek(Included(middle.clone()), Unbounded), [row_ptr]);
            prop_assert_eq!(seek(Unbounded, Included(middle.clone())), [row_ptr]);
            prop_assert_eq!(seek(Included(middle.clone()), Included(middle.clone())), [row_ptr]);
            // Excluding middle as the start/end shouldn't find the row.
            prop_assert_eq!(seek(Excluded(middle.clone()), Unbounded), []);
            prop_assert_eq!(seek(Excluded(middle.clone()), Included(end.clone())), []);
            prop_assert_eq!(seek(Unbounded, Excluded(middle.clone())), []);
            prop_assert_eq!(seek(Included(start.clone()), Excluded(middle.clone())), []);
            // Including start and end should find the row.
            prop_assert_eq!(seek(Included(start.clone()), Unbounded), [row_ptr]);
            prop_assert_eq!(seek(Unbounded, Included(end.clone())), [row_ptr]);
            prop_assert_eq!(seek(Included(start.clone()), Included(end.clone())), [row_ptr]);
            // Excluding start/end should find the row when `start, end != middle`.
            if start < middle && middle < end {
                prop_assert_eq!(seek(Excluded(start.clone()), Excluded(end.clone())), [row_ptr]);
            }
            if start < middle {
                prop_assert_eq!(seek(Excluded(start.clone()), Included(end.clone())), [row_ptr]);
                prop_assert_eq!(seek(Excluded(start.clone()), Unbounded), [row_ptr]);
            }
            if middle < end {
                prop_assert_eq!(seek(Included(start.clone()), Excluded(end.clone())), [row_ptr]);
                prop_assert_eq!(seek(Unbounded, Excluded(end.clone())), [row_ptr]);
            }
        }

        #[test]
        fn multi_col_point_scans_work(
            is_unique: bool,
            index_kind: IndexKind,
            (prefix_ty, prefix_val) in generate_typed_value(),
            (middle_ty, [included, excluded]) in gen_with(generate_algebraic_type(), |ty| uniform(generate_algebraic_value(ty))),
            (suffix_ty, suffix_val) in generate_typed_value(),
        ) {
            prop_assume!(included != excluded);

            // Make the product type.
            let ty = ProductType::from([prefix_ty, middle_ty, suffix_ty]);
            let index = new_index(&ty, &[0, 1, 2].into(), is_unique, index_kind);

            // Make the row and the other one.
            let row = product![prefix_val.clone(), included.clone(), suffix_val.clone()];
            let other_row = product![prefix_val, excluded, suffix_val];

            // Make a table, add the index, and insert the row.
            let (mut table, blob_store) = setup(ty);
            unsafe { table.add_index(IndexId::SENTINEL, index) };
            let (_, row_ref) = table.insert(&blob_store, &row).unwrap();
            let row_ptr = row_ref.pointer();
            let index = table.get_index_by_id(IndexId::SENTINEL).unwrap();

            prop_assert_eq!(seek_point(index, &row.into()).collect::<Vec<_>>(), [row_ptr]);
            prop_assert_eq!(seek_point(index, &other_row.into()).collect::<Vec<_>>(), []);
        }
    }
}
