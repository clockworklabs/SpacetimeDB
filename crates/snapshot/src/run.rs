//! Sorted runs: the form in which a snapshot persists an index or a pointer map.
//!
//! A run holds an index's entries as *physical keys*, sorted and unique:
//!
//! ```text
//! PhysicalKey, index:       { key: <the index's key type>, row: u64 }   order: key, then row
//! PhysicalKey, pointer map: { row_hash: u64, row: u64 }                 order: row_hash, then row
//! ```
//!
//! A pointer map's physical key is an index's with a `U64` key, so one format serves both.
//! `row` is a `RowPointer`'s packed `u64`, ordered as an unsigned integer.
//!
//! The entries are stored as a tree of content-addressed pages:
//!
//! ```text
//!             Directory                 root
//!            /    |    \
//!    Directory  Directory  ...
//!     /    \       |
//!  Leaf   Leaf   Leaf  ...             leaves hold entries in physical-key order
//! ```
//!
//! A page is the BSATN encoding of:
//!
//! ```text
//! RunPage   = Leaf(Items<PhysicalKey>) | Directory(Items<Child>)
//! Child     = { first_key: PhysicalKey, page: IndexPageHash }
//! Items<T>  = { offsets: [u32], bytes: [u8] }
//! ```
//!
//! `bytes` holds the items' BSATN encodings, concatenated in order,
//! and `offsets[i]` is where item `i` starts.
//! The offsets start at byte [`OFFSETS_START`], after the tag and the offsets' length,
//! so a reader can binary-search a page in place, decoding only the items it compares.
//! `first_key` is the first physical key under the child page.
//! The page hash is encoded as a snapshot manifest's page hashes are.
//!
//! A run is built level by level. Each level packs its items, in order, into pages:
//! a page takes the next item unless that would push its encoded size past the target size
//! and the page already holds the level's minimum number of items.
//! The first level with a single page is the root. An empty index has no run.
//! Pages are emitted bottom-up, so every page is emitted after the pages it points to.

use spacetimedb_sats::{bsatn, AlgebraicType, AlgebraicValue};
use spacetimedb_table::tiered::IndexPageHash;
use std::cmp::Ordering;

/// The version of the run format: the row hash, BSATN keys, key order and page layout.
///
/// A persisted index with another version is incompatible.
pub const FORMAT_VERSION: u32 = 1;

/// The encoded size a page is packed up to, unless a single item is larger.
pub const PAGE_SIZE_TARGET_BYTES: u32 = 64 * 1024;

/// Where a page's offsets start: after the tag (1 byte) and the offsets' length (4 bytes).
pub const OFFSETS_START: u32 = 5;

const LEAF_TAG: u8 = 0;
const DIRECTORY_TAG: u8 = 1;

/// The fewest items a leaf holds before it may be closed for being full.
const LEAF_ITEMS_MIN: u32 = 1;
/// The fewest items a directory holds before it may be closed for being full.
/// With at least two children per directory page, every level has fewer pages than the one below.
const DIRECTORY_ITEMS_MIN: u32 = 2;

/// The encoded size of a page hash inside a `Child`: a length-prefixed byte array.
const CHILD_HASH_SIZE: u32 = 4 + IndexPageHash::SIZE as u32;

/// The most levels a run can have.
///
/// Every directory page has at least two children, so level `n` has at most `2^-n` as many pages
/// as the leaves, and 64 levels would need more than `u64::MAX` leaves.
pub const LEVELS_MAX: u32 = 64;

/// The encoded size of a page holding `items_count` items of `items_bytes` total bytes.
fn page_size(items_count: u32, items_bytes: u32) -> u64 {
    // Tag, offsets' length, offsets, bytes' length, bytes.
    1 + 4 + 4 * u64::from(items_count) + 4 + u64::from(items_bytes)
}

/// Encodes `{ key, row }`, the physical key of an index entry, onto `bytes`.
fn encode_physical_key(bytes: &mut Vec<u8>, key: &AlgebraicValue, row: u64) {
    // BSATN encodes a product as its fields in order, with no prefix.
    bsatn::to_writer(bytes, key).expect("encoding an `AlgebraicValue` into a `Vec` cannot fail");
    bytes.extend_from_slice(&row.to_le_bytes());
}

/// Encodes a page with `tag` and `items`.
fn encode_page(tag: u8, offsets: &[u32], items_bytes: &[u8]) -> Vec<u8> {
    let offsets_count = u32::try_from(offsets.len()).expect("a page holds fewer than `u32::MAX` items");
    let items_bytes_len = u32::try_from(items_bytes.len()).expect("a page is shorter than `u32::MAX` bytes");
    assert!(offsets_count > 0, "a page holds at least one item");
    assert_eq!(offsets[0], 0, "the first item starts at the beginning of `bytes`");

    let size = page_size(offsets_count, items_bytes_len);
    let mut page = Vec::with_capacity(usize::try_from(size).expect("a page fits in memory"));
    page.push(tag);
    page.extend_from_slice(&offsets_count.to_le_bytes());
    for offset in offsets {
        page.extend_from_slice(&offset.to_le_bytes());
    }
    page.extend_from_slice(&items_bytes_len.to_le_bytes());
    page.extend_from_slice(items_bytes);
    assert_eq!(page.len() as u64, size);
    page
}

/// One level of a run being written: the open page and how many pages the level has closed.
struct Level {
    offsets: Vec<u32>,
    items_bytes: Vec<u8>,
    /// The encoded first physical key under the open page.
    first_key: Vec<u8>,
    pages_closed: u64,
    items_min: u32,
}

impl Level {
    fn new(items_min: u32) -> Self {
        Self {
            offsets: Vec::new(),
            items_bytes: Vec::new(),
            first_key: Vec::new(),
            pages_closed: 0,
            items_min,
        }
    }

    fn items_count(&self) -> u32 {
        u32::try_from(self.offsets.len()).expect("a page holds fewer than `u32::MAX` items")
    }

    fn items_bytes_len(&self) -> u32 {
        u32::try_from(self.items_bytes.len()).expect("a page is shorter than `u32::MAX` bytes")
    }

    /// Returns whether adding an item of `item_len` bytes must wait for a new page.
    fn is_full_for(&self, item_len: u32, page_size_target: u32) -> bool {
        let size_after = page_size(self.items_count(), self.items_bytes_len()) + 4 + u64::from(item_len);
        size_after > u64::from(page_size_target) && self.items_count() >= self.items_min
    }
}

/// Writes a run from entries given in physical-key order, one open page per level,
/// and hands each finished page to `emit_page`.
pub struct RunWriter<E, F: FnMut(IndexPageHash, &[u8]) -> Result<(), E>> {
    levels: Vec<Level>,
    /// The last entry pushed, to check that entries arrive sorted and unique.
    last_entry: Option<(AlgebraicValue, u64)>,
    entries_count: u64,
    page_size_target: u32,
    emit_page: F,
}

impl<E, F: FnMut(IndexPageHash, &[u8]) -> Result<(), E>> RunWriter<E, F> {
    /// Returns a writer that hands each finished page, with its hash, to `emit_page`.
    pub fn new(emit_page: F) -> Self {
        Self::with_page_size_target(PAGE_SIZE_TARGET_BYTES, emit_page)
    }

    /// Returns a writer that packs pages up to `page_size_target` bytes.
    /// Tests use small targets to build deep runs from few entries.
    fn with_page_size_target(page_size_target: u32, emit_page: F) -> Self {
        assert!(page_size_target > 0);
        Self {
            levels: vec![Level::new(LEAF_ITEMS_MIN)],
            last_entry: None,
            entries_count: 0,
            page_size_target,
            emit_page,
        }
    }

    /// Adds the entry `{ key, row }`, which must sort after every entry added before it.
    pub fn push(&mut self, key: AlgebraicValue, row: u64) -> Result<(), E> {
        if let Some((last_key, last_row)) = &self.last_entry {
            let order = last_key.cmp(&key).then(last_row.cmp(&row));
            assert_eq!(order, Ordering::Less, "run entries must be pushed sorted and unique");
        }

        let mut item = Vec::new();
        encode_physical_key(&mut item, &key, row);
        self.push_item(0, item, None)?;

        self.last_entry = Some((key, row));
        self.entries_count += 1;
        Ok(())
    }

    /// Adds `item` to the open page of `level`, closing that page first if it is full,
    /// and carries each closed page up as a child of the level above.
    ///
    /// `first_key` is the first physical key under `item`, or `None` if `item` is a physical key.
    fn push_item(&mut self, mut level: usize, mut item: Vec<u8>, mut first_key: Option<Vec<u8>>) -> Result<(), E> {
        // Each iteration either returns or moves up a level, and there are at most `LEVELS_MAX` levels.
        for _ in 0..LEVELS_MAX {
            let item_len = u32::try_from(item.len()).expect("an item is shorter than `u32::MAX` bytes");
            if !self.levels[level].is_full_for(item_len, self.page_size_target) {
                self.add_to_open_page(level, item, first_key);
                return Ok(());
            }

            let (child, child_first_key) = self.close_open_page(level)?;
            self.add_to_open_page(level, item, first_key);
            level += 1;
            item = child;
            first_key = Some(child_first_key);
        }
        unreachable!("a run has fewer than {LEVELS_MAX} levels")
    }

    /// Adds `item`, whose first physical key is `first_key` or else `item` itself,
    /// to the open page of `level`.
    fn add_to_open_page(&mut self, level: usize, item: Vec<u8>, first_key: Option<Vec<u8>>) {
        let open = &mut self.levels[level];
        if open.offsets.is_empty() {
            open.first_key = first_key.unwrap_or_else(|| item.clone());
        }
        open.offsets.push(open.items_bytes_len());
        open.items_bytes.extend_from_slice(&item);
    }

    /// Emits the open page of `level`, making sure the level above exists,
    /// and returns the `Child` item pointing to the page, and the page's first physical key.
    fn close_open_page(&mut self, level: usize) -> Result<(Vec<u8>, Vec<u8>), E> {
        let (hash, first_key) = self.emit_open_page(level)?;
        self.levels[level].pages_closed += 1;

        if level + 1 == self.levels.len() {
            assert!(
                (self.levels.len() as u32) < LEVELS_MAX,
                "a run has fewer than {LEVELS_MAX} levels"
            );
            self.levels.push(Level::new(DIRECTORY_ITEMS_MIN));
        }

        // A `Child` is its first physical key, then the page hash.
        let mut child = first_key.clone();
        bsatn::to_writer(&mut child, &blake3::Hash::from(hash)).expect("encoding into a `Vec` cannot fail");
        assert_eq!(child.len(), first_key.len() + CHILD_HASH_SIZE as usize);
        Ok((child, first_key))
    }

    /// Encodes and emits the open page of `level`, leaving it empty,
    /// and returns its hash and its first physical key.
    fn emit_open_page(&mut self, level: usize) -> Result<(IndexPageHash, Vec<u8>), E> {
        let tag = if level == 0 { LEAF_TAG } else { DIRECTORY_TAG };
        let open = &mut self.levels[level];
        let page = encode_page(tag, &open.offsets, &open.items_bytes);
        let hash = IndexPageHash::hash_from_bytes(&page);
        open.offsets.clear();
        open.items_bytes.clear();
        let first_key = std::mem::take(&mut open.first_key);

        (self.emit_page)(hash, &page)?;
        Ok((hash, first_key))
    }

    /// Emits every open page and returns the hash of the root page,
    /// or `None` if no entries were pushed.
    pub fn finish(mut self) -> Result<Option<IndexPageHash>, E> {
        if self.entries_count == 0 {
            assert_eq!(self.levels.len(), 1);
            assert!(self.levels[0].offsets.is_empty());
            return Ok(None);
        }

        // Each iteration either returns or closes a page into a higher level,
        // and there are at most `LEVELS_MAX` levels.
        for level in 0..LEVELS_MAX as usize {
            let is_top = level + 1 == self.levels.len();
            let open = &self.levels[level];
            // A push into a level always leaves its open page with an item.
            assert!(!open.offsets.is_empty(), "level {level} has an open page");
            if is_top && open.pages_closed == 0 {
                // The first level with a single page is the root.
                let (root, _) = self.emit_open_page(level)?;
                return Ok(Some(root));
            }
            // Only closing a page creates the level above it.
            assert!(open.pages_closed > 0 || !is_top);
            let (child, first_key) = self.close_open_page(level)?;
            self.push_item(level + 1, child, Some(first_key))?;
        }
        unreachable!("a run has fewer than {LEVELS_MAX} levels")
    }
}

/// An error reading a run.
#[derive(Debug, thiserror::Error)]
pub enum RunReadError<E> {
    #[error("failed to read index page {0:?}: {1}")]
    Read(IndexPageHash, E),
    #[error("index page {expected:?} hashes to {computed:?}")]
    HashMismatch {
        expected: IndexPageHash,
        computed: IndexPageHash,
    },
    #[error("index page {0:?} is malformed: {1}")]
    Malformed(IndexPageHash, String),
}

/// A decoded page: its kind and its items, borrowed from the page's bytes.
struct PageView<'a> {
    is_leaf: bool,
    items: Vec<&'a [u8]>,
}

/// Decodes the encoded page `bytes`, checking its layout.
fn decode_page(bytes: &[u8]) -> Result<PageView<'_>, String> {
    let take = |bytes: &mut &[u8], len: usize| -> Result<Vec<u8>, String> {
        if bytes.len() < len {
            return Err(format!("ends {} bytes early", len - bytes.len()));
        }
        let (head, tail) = bytes.split_at(len);
        *bytes = tail;
        Ok(head.to_vec())
    };
    let take_u32 = |bytes: &mut &[u8]| -> Result<u32, String> {
        let le: [u8; 4] = take(bytes, 4)?.try_into().unwrap();
        Ok(u32::from_le_bytes(le))
    };

    let mut rest = bytes;
    let is_leaf = match take(&mut rest, 1)?[0] {
        LEAF_TAG => true,
        DIRECTORY_TAG => false,
        tag => return Err(format!("unknown tag {tag}")),
    };
    let offsets_count = take_u32(&mut rest)?;
    if offsets_count == 0 {
        return Err("holds no items".into());
    }
    let mut offsets = Vec::new();
    for _ in 0..offsets_count {
        offsets.push(take_u32(&mut rest)?);
    }
    let items_bytes_len = take_u32(&mut rest)? as usize;
    if rest.len() != items_bytes_len {
        return Err(format!("holds {} item bytes, not {items_bytes_len}", rest.len()));
    }

    if offsets[0] != 0 {
        return Err(format!("first item starts at {}", offsets[0]));
    }
    let mut items = Vec::with_capacity(offsets.len());
    for (i, &start) in offsets.iter().enumerate() {
        let end = offsets.get(i + 1).map_or(items_bytes_len, |&end| end as usize);
        let start = start as usize;
        if start >= end || end > items_bytes_len {
            return Err(format!("item {i} spans {start}..{end} of {items_bytes_len} bytes"));
        }
        items.push(&rest[start..end]);
    }
    Ok(PageView { is_leaf, items })
}

/// Splits the encoded `Child` `item` into its encoded first physical key and its page hash.
fn split_child(item: &[u8]) -> Result<(&[u8], IndexPageHash), String> {
    let hash_size = CHILD_HASH_SIZE as usize;
    if item.len() <= hash_size {
        return Err(format!("child of {} bytes has no first key", item.len()));
    }
    let (first_key, hash) = item.split_at(item.len() - hash_size);
    let hash: blake3::Hash = bsatn::from_slice(hash).map_err(|e| format!("bad child hash: {e}"))?;
    Ok((first_key, IndexPageHash::from_bytes(*hash.as_bytes())))
}

/// Decodes the encoded physical key `item` into its key, typed at `key_type`, and its row.
fn decode_physical_key(item: &[u8], key_type: &AlgebraicType) -> Result<(AlgebraicValue, u64), String> {
    let mut rest = item;
    let key = AlgebraicValue::decode(key_type, &mut rest).map_err(|e| format!("bad key: {e}"))?;
    let row: [u8; 8] = rest
        .try_into()
        .map_err(|_| format!("key is followed by {} bytes, not a row", rest.len()))?;
    Ok((key, u64::from_le_bytes(row)))
}

/// Reads the page `hash` through `read_page` and checks that its bytes hash to `hash`.
fn read_verified<E>(
    hash: IndexPageHash,
    read_page: &mut impl FnMut(IndexPageHash) -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, RunReadError<E>> {
    let bytes = read_page(hash).map_err(|e| RunReadError::Read(hash, e))?;
    let computed = IndexPageHash::hash_from_bytes(&bytes);
    if computed != hash {
        return Err(RunReadError::HashMismatch {
            expected: hash,
            computed,
        });
    }
    Ok(bytes)
}

/// Returns the pages the encoded page `bytes` points to, in order: none for a leaf.
///
/// The caller checks `bytes` against the page's hash first.
pub fn child_pages(bytes: &[u8]) -> Result<Vec<IndexPageHash>, String> {
    let page = decode_page(bytes)?;
    if page.is_leaf {
        return Ok(Vec::new());
    }
    page.items
        .iter()
        .map(|item| split_child(item).map(|(_, hash)| hash))
        .collect()
}

/// Calls `visit` on the hash and bytes of every page of the run rooted at `root`,
/// parents before children, reading pages through `read_page`.
///
/// This needs no key type: a `Child`'s page hash is at the end of its encoding.
pub fn walk_pages<E>(
    root: IndexPageHash,
    mut read_page: impl FnMut(IndexPageHash) -> Result<Vec<u8>, E>,
    mut visit: impl FnMut(IndexPageHash, &[u8]),
) -> Result<(), RunReadError<E>> {
    let mut stack = vec![root];
    // Each iteration pops one page, and a run is finite, so this ends once every page is visited.
    while let Some(hash) = stack.pop() {
        let bytes = read_verified(hash, &mut read_page)?;
        let page = decode_page(&bytes).map_err(|e| RunReadError::Malformed(hash, e))?;
        if !page.is_leaf {
            // Push in reverse so that children are visited in order.
            for item in page.items.iter().rev() {
                let (_, child) = split_child(item).map_err(|e| RunReadError::Malformed(hash, e))?;
                stack.push(child);
            }
        }
        visit(hash, &bytes);
    }
    Ok(())
}

/// Calls `on_entry` on every entry of the run rooted at `root`, in physical-key order,
/// with keys typed at `key_type`, reading pages through `read_page`.
///
/// Checks each page's hash, that entries are sorted and unique,
/// and that each `Child`'s first key is the first key under its page.
pub fn read_entries<E>(
    root: IndexPageHash,
    key_type: &AlgebraicType,
    mut read_page: impl FnMut(IndexPageHash) -> Result<Vec<u8>, E>,
    mut on_entry: impl FnMut(AlgebraicValue, u64),
) -> Result<(), RunReadError<E>> {
    // Each page, with the first physical key its parent recorded for it.
    let mut stack: Vec<(IndexPageHash, Option<Vec<u8>>)> = vec![(root, None)];
    let mut last_entry: Option<(AlgebraicValue, u64)> = None;

    // Each iteration pops one page, and a run is finite, so this ends once every page is read.
    while let Some((hash, expected_first_key)) = stack.pop() {
        let malformed = |e: String| RunReadError::Malformed(hash, e);
        let bytes = read_verified(hash, &mut read_page)?;
        let page = decode_page(&bytes).map_err(malformed)?;

        let first_key = if page.is_leaf {
            page.items[0]
        } else {
            split_child(page.items[0]).map_err(malformed)?.0
        };
        if let Some(expected) = expected_first_key
            && expected != first_key
        {
            return Err(malformed("first key differs from its parent's record".into()));
        }

        if page.is_leaf {
            for item in page.items {
                let (key, row) = decode_physical_key(item, key_type).map_err(malformed)?;
                if let Some((last_key, last_row)) = &last_entry
                    && last_key.cmp(&key).then(last_row.cmp(&row)) != Ordering::Less
                {
                    return Err(malformed("entries are not sorted and unique".into()));
                }
                last_entry = Some((key.clone(), row));
                on_entry(key, row);
            }
        } else {
            for item in page.items.iter().rev() {
                let (first_key, child) = split_child(item).map_err(malformed)?;
                stack.push((child, Some(first_key.to_vec())));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use spacetimedb_sats::{ArrayValue, ProductValue};
    use std::collections::BTreeMap;
    use std::convert::Infallible;

    type Pages = BTreeMap<[u8; 32], Vec<u8>>;

    /// Writes `entries` as a run with pages of up to `page_size_target` bytes,
    /// returning the root and every page, in the order they were emitted.
    fn write(
        entries: &[(AlgebraicValue, u64)],
        page_size_target: u32,
    ) -> (Option<IndexPageHash>, Vec<(IndexPageHash, Vec<u8>)>) {
        let mut emitted = Vec::new();
        let mut writer = RunWriter::with_page_size_target(page_size_target, |hash, page: &[u8]| {
            emitted.push((hash, page.to_vec()));
            Ok::<(), Infallible>(())
        });
        for (key, row) in entries {
            writer.push(key.clone(), *row).unwrap();
        }
        let root = writer.finish().unwrap();
        (root, emitted)
    }

    fn pages_by_hash(emitted: &[(IndexPageHash, Vec<u8>)]) -> Pages {
        emitted
            .iter()
            .map(|(hash, page)| (*hash.as_bytes(), page.clone()))
            .collect()
    }

    fn read(root: IndexPageHash, key_type: &AlgebraicType, pages: &Pages) -> Vec<(AlgebraicValue, u64)> {
        let mut entries = Vec::new();
        read_entries(
            root,
            key_type,
            |hash| {
                pages
                    .get(hash.as_bytes())
                    .cloned()
                    .ok_or_else(|| "missing page".to_string())
            },
            |key, row| entries.push((key, row)),
        )
        .unwrap();
        entries
    }

    fn u64_entries(count: u64) -> Vec<(AlgebraicValue, u64)> {
        (0..count).map(|i| (AlgebraicValue::U64(i / 3), i)).collect()
    }

    fn sorted_string_entries() -> impl Strategy<Value = Vec<(AlgebraicValue, u64)>> {
        proptest::collection::btree_set(("[a-z]{0,40}", any::<u64>()), 0..300).prop_map(|set| {
            set.into_iter()
                .map(|(key, row)| (AlgebraicValue::String(key.into()), row))
                .collect()
        })
    }

    #[test]
    fn empty_run_has_no_root() {
        let (root, emitted) = write(&[], PAGE_SIZE_TARGET_BYTES);
        assert_eq!(root, None);
        assert!(emitted.is_empty());
    }

    #[test]
    fn single_page_run_is_a_leaf_root() {
        let entries = u64_entries(10);
        let (root, emitted) = write(&entries, PAGE_SIZE_TARGET_BYTES);
        assert_eq!(emitted.len(), 1);
        assert_eq!(root, Some(emitted[0].0));
        assert_eq!(emitted[0].1[0], LEAF_TAG);
        assert_eq!(
            read(root.unwrap(), &AlgebraicType::U64, &pages_by_hash(&emitted)),
            entries
        );
    }

    proptest! {
        #[test]
        fn round_trip(entries in sorted_string_entries(), page_size_target in 40u32..2000) {
            let (root, emitted) = write(&entries, page_size_target);
            prop_assert_eq!(root.is_none(), entries.is_empty());
            if let Some(root) = root {
                // The root is emitted last: every page comes after the pages it points to.
                prop_assert_eq!(emitted.last().unwrap().0, root);
                let pages = pages_by_hash(&emitted);
                prop_assert_eq!(read(root, &AlgebraicType::String, &pages), entries);
            }
        }

        #[test]
        fn writing_is_deterministic(entries in sorted_string_entries(), page_size_target in 40u32..2000) {
            prop_assert_eq!(write(&entries, page_size_target), write(&entries, page_size_target));
        }

        #[test]
        fn pages_are_packed_to_the_target(entries in sorted_string_entries(), page_size_target in 40u32..2000) {
            let (root, emitted) = write(&entries, page_size_target);
            let Some(root) = root else { return Ok(()) };
            let pages = pages_by_hash(&emitted);

            // Walk each level left to right and check each page against the next page's first item.
            let mut level = vec![root];
            for _ in 0..LEVELS_MAX {
                let decoded: Vec<_> = level.iter().map(|hash| decode_page(&pages[hash.as_bytes()]).unwrap()).collect();
                let is_leaf = decoded[0].is_leaf;
                let items_min = if is_leaf { LEAF_ITEMS_MIN } else { DIRECTORY_ITEMS_MIN };
                for (i, page) in decoded.iter().enumerate() {
                    prop_assert_eq!(page.is_leaf, is_leaf);
                    let items_count = page.items.len() as u32;
                    let items_bytes: u32 = page.items.iter().map(|item| item.len() as u32).sum();
                    let size = page_size(items_count, items_bytes);
                    // A page exceeds the target only if it holds no more than the minimum.
                    prop_assert!(size <= u64::from(page_size_target) || items_count <= items_min);
                    // A page closed before the last one held the minimum and was full for the next item.
                    if let Some(next) = decoded.get(i + 1) {
                        let next_item_len = next.items[0].len() as u64;
                        prop_assert!(items_count >= items_min);
                        prop_assert!(size + 4 + next_item_len > u64::from(page_size_target));
                    }
                }
                if is_leaf {
                    break;
                }
                level = decoded
                    .iter()
                    .flat_map(|page| page.items.iter().map(|item| split_child(item).unwrap().1))
                    .collect();
            }
        }
    }

    #[test]
    fn deep_runs_record_first_keys() {
        let entries = u64_entries(2000);
        let (root, emitted) = write(&entries, 100);
        let root = root.unwrap();
        let pages = pages_by_hash(&emitted);
        assert!(!decode_page(&pages[root.as_bytes()]).unwrap().is_leaf);

        // Every child's first key is the first key under its page.
        for (_, page) in &emitted {
            let page = decode_page(page).unwrap();
            if page.is_leaf {
                continue;
            }
            for item in page.items {
                let (first_key, child) = split_child(item).unwrap();
                let mut under = child;
                for _ in 0..LEVELS_MAX {
                    let page = decode_page(&pages[under.as_bytes()]).unwrap();
                    if page.is_leaf {
                        assert_eq!(page.items[0], first_key);
                        break;
                    }
                    under = split_child(page.items[0]).unwrap().1;
                }
            }
        }
        assert_eq!(read(root, &AlgebraicType::U64, &pages), entries);
    }

    #[test]
    fn items_larger_than_the_target_get_their_own_page() {
        let big = "x".repeat(300);
        let entries: Vec<_> = (0..5u64)
            .map(|i| (AlgebraicValue::String(format!("{i}{big}").into()), i))
            .collect();
        let (root, emitted) = write(&entries, 100);
        let leaves: Vec<_> = emitted.iter().filter(|(_, page)| page[0] == LEAF_TAG).collect();
        assert_eq!(leaves.len(), entries.len());
        let pages = pages_by_hash(&emitted);
        assert_eq!(read(root.unwrap(), &AlgebraicType::String, &pages), entries);
    }

    #[test]
    fn page_encoding_is_bsatn_with_offsets_at_byte_5() {
        let items: [&[u8]; 3] = [b"ab", b"cde", b"f"];
        let offsets = [0u32, 2, 5];
        let items_bytes = items.concat();
        let page = encode_page(LEAF_TAG, &offsets, &items_bytes);

        let bsatn = bsatn::to_vec(&AlgebraicValue::sum(
            LEAF_TAG,
            AlgebraicValue::product(ProductValue::from([
                AlgebraicValue::Array(ArrayValue::U32(offsets.into())),
                AlgebraicValue::Array(ArrayValue::U8(items_bytes.clone().into())),
            ])),
        ))
        .unwrap();
        assert_eq!(page, bsatn);

        let start = OFFSETS_START as usize;
        assert_eq!(&page[1..start], &3u32.to_le_bytes());
        for (i, offset) in offsets.iter().enumerate() {
            assert_eq!(&page[start + 4 * i..start + 4 * i + 4], &offset.to_le_bytes());
        }

        let decoded = decode_page(&page).unwrap();
        assert!(decoded.is_leaf);
        assert_eq!(decoded.items, items);
    }

    #[test]
    #[should_panic(expected = "sorted and unique")]
    fn unsorted_entries_are_rejected() {
        write(
            &[(AlgebraicValue::U64(2), 0), (AlgebraicValue::U64(1), 0)],
            PAGE_SIZE_TARGET_BYTES,
        );
    }

    #[test]
    #[should_panic(expected = "sorted and unique")]
    fn duplicate_entries_are_rejected() {
        write(
            &[(AlgebraicValue::U64(1), 7), (AlgebraicValue::U64(1), 7)],
            PAGE_SIZE_TARGET_BYTES,
        );
    }

    #[test]
    fn corrupted_pages_fail_to_read() {
        let entries = u64_entries(100);
        let (root, emitted) = write(&entries, 100);
        let mut pages = pages_by_hash(&emitted);
        let (_, leaf) = emitted.iter().find(|(_, page)| page[0] == LEAF_TAG).unwrap();
        let leaf_hash = IndexPageHash::hash_from_bytes(leaf);
        pages.get_mut(leaf_hash.as_bytes()).unwrap()[6] ^= 1;

        let result = read_entries(
            root.unwrap(),
            &AlgebraicType::U64,
            |hash| {
                pages
                    .get(hash.as_bytes())
                    .cloned()
                    .ok_or_else(|| "missing page".to_string())
            },
            |_, _| {},
        );
        assert!(matches!(result, Err(RunReadError::HashMismatch { .. })));
    }

    #[test]
    fn walk_visits_every_page_once() {
        let entries = u64_entries(500);
        let (root, emitted) = write(&entries, 100);
        let pages = pages_by_hash(&emitted);
        let mut visited = Vec::new();
        walk_pages(
            root.unwrap(),
            |hash| {
                pages
                    .get(hash.as_bytes())
                    .cloned()
                    .ok_or_else(|| "missing page".to_string())
            },
            |hash, _| visited.push(*hash.as_bytes()),
        )
        .unwrap();
        visited.sort();
        let mut expected: Vec<_> = emitted.iter().map(|(hash, _)| *hash.as_bytes()).collect();
        expected.sort();
        expected.dedup();
        assert_eq!(visited, expected);
    }
}
