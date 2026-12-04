use crate::error::IdentifierError;
use lean_string::LeanString;
use spacetimedb_data_structures::map::{Equivalent, HashSet};
use spacetimedb_sats::raw_identifier::{RawIdentifier, RawNamespacedIdentifier};
use spacetimedb_sats::{impl_deserialize, impl_serialize, impl_st};
use std::borrow::Borrow;
use std::fmt::{self, Debug, Display};
use std::ops::Deref;
use std::sync::Arc;
use unicode_ident::{is_xid_continue, is_xid_start};
use unicode_normalization::UnicodeNormalization;

lazy_static::lazy_static! {
    /// TODO(1.0): Pull in the rest of the reserved identifiers from the Identifier Proposal once that's merged.
    static ref RESERVED_IDENTIFIERS: HashSet<&'static str> = include_str!("reserved_identifiers.txt").lines().collect();
}

/// A valid SpacetimeDB Identifier.
///
/// Identifiers must be normalized according to [Unicode Standard Annex 15](https://www.unicode.org/reports/tr15/), normalization form C
/// (Canonical Decomposition followed by Canonical Composition).
/// Following Rust, we use the identifier rules defined by [Unicode Standard Annex 31](https://www.unicode.org/reports/tr31/tr31-37.html) to validate identifiers.
/// We allow underscores as well as any XID_Start character to start an identifier.
///
/// In addition, we forbid the use of any identifier reserved by [PostgreSQL](https://www.postgresql.org/docs/current/sql-keywords-appendix.html).
/// Any string that is converted into a reserved word by the Rust function
/// [`String::to_uppercase`](https://doc.rust-lang.org/std/string/struct.String.html#method.to_uppercase) will be rejected.
///
/// The list of reserved words can be found in the file `SpacetimeDB/crates/sats/db/reserved_identifiers.txt`.
///
/// Internally, this is just a raw identifier with some validation on construction.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identifier {
    id: RawIdentifier,
}

impl_st!([] Identifier, ts => RawIdentifier::make_type(ts));
impl_serialize!([] Identifier, (self, ser) => ser.serialize_str(&self.id));
impl_deserialize!([] Identifier, de => RawIdentifier::deserialize(de).map(Self::new_unsafe_assume_valid));

/// Validates that `name` is a valid identifier string
pub fn validate_identifier(name: &str) -> Result<(), IdentifierError> {
    if name.is_empty() {
        return Err(IdentifierError::Empty {});
    }

    // Convert to Unicode Normalization Form C (canonical decomposition followed by composition).
    if name.nfc().zip(name.chars()).any(|(a, b)| a != b) {
        return Err(IdentifierError::NotCanonicalized {
            name: RawIdentifier::new(name),
        });
    }

    let mut chars = name.chars();

    let start = chars.next().ok_or(IdentifierError::Empty {})?;
    if !is_xid_start(start) && start != '_' {
        return Err(IdentifierError::InvalidStart {
            name: RawIdentifier::new(name),
            invalid_start: start,
        });
    }

    for char_ in chars {
        if !is_xid_continue(char_) {
            return Err(IdentifierError::InvalidContinue {
                name: RawIdentifier::new(name),
                invalid_continue: char_,
            });
        }
    }

    if Identifier::is_reserved(name) {
        return Err(IdentifierError::Reserved {
            name: RawIdentifier::new(name),
        });
    }

    Ok(())
}

impl Identifier {
    /// Returns a new identifier **without validating the input**.
    ///
    /// Prefer [`Identifier::new`]. This exists only for names that were already
    /// validated on the way in and are being reconstructed from storage or from
    /// the wire; using it anywhere else defeats the point of the type.
    pub const fn new_unsafe_assume_valid(name: RawIdentifier) -> Self {
        Self { id: name }
    }

    /// Validates that the input string is a valid identifier.
    ///
    /// Currently, this rejects non-canonicalized identifiers.
    /// Eventually, it will be changed to canonicalize the input string.
    pub fn new(name: RawIdentifier) -> Result<Self, IdentifierError> {
        validate_identifier(&name)?;
        Ok(Identifier { id: name })
    }

    pub fn for_test(name: impl AsRef<str>) -> Self {
        Identifier::new(RawIdentifier::new(name.as_ref())).unwrap()
    }

    /// Returns the raw identifier of this identifier.
    pub fn as_raw(&self) -> &RawIdentifier {
        &self.id
    }

    /// Check if a string is a reserved identifier.
    pub fn is_reserved(name: &str) -> bool {
        RESERVED_IDENTIFIERS.contains(&*name.to_uppercase())
    }
}

impl Debug for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(&self.id, f)
    }
}

impl Display for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.id, f)
    }
}

impl Deref for Identifier {
    type Target = str;

    fn deref(&self) -> &str {
        &self.id
    }
}

impl Borrow<str> for Identifier {
    fn borrow(&self) -> &str {
        self
    }
}

impl Equivalent<Identifier> for String {
    fn equivalent(&self, other: &Identifier) -> bool {
        self.as_str().equivalent(other)
    }
}

impl PartialEq<str> for Identifier {
    fn eq(&self, other: &str) -> bool {
        &self.id[..] == other
    }
}

impl PartialEq<Identifier> for str {
    fn eq(&self, other: &Identifier) -> bool {
        other == self
    }
}

impl From<Identifier> for RawIdentifier {
    fn from(id: Identifier) -> Self {
        id.id
    }
}

/// A non-empty, dot-separated sequence of validated [`Identifier`] segments.
///
/// Used for fully-qualified names of submodule items, e.g.:
/// - `"lib.library_table"` (table name)
/// - `"lib.library_table_id_idx_btree"` (index name)
///
/// Root-level items have a single segment (e.g., `"user"`).
/// Constructed only from already-validated [`Identifier`]s.
#[derive(Clone)]
pub struct NamespacedIdentifier {
    /// always non-empty.
    segments: Arc<[Identifier]>,
    /// Cached dot-joined rendering of `segments`.
    joined: LeanString,
}

impl_st!([] NamespacedIdentifier, ts => RawNamespacedIdentifier::make_type(ts));
impl_serialize!([] NamespacedIdentifier, (self, ser) => ser.serialize_str(&self.joined));
// Stored names were validated when created; segments are trusted here,
// mirroring `Identifier`'s own deserialization.
impl_deserialize!([] NamespacedIdentifier, de =>
    RawNamespacedIdentifier::deserialize(de).map(|raw| Self::new_unsafe_assume_valid(&raw)));

impl NamespacedIdentifier {
    /// Construct from validated segments. Panics if `segments` is empty.
    pub fn from_segments(segments: Vec<Identifier>) -> Self {
        assert!(
            !segments.is_empty(),
            "NamespacedIdentifier must have at least one segment"
        );
        Self {
            joined: segments.join(".").into(),
            segments: segments.into(),
        }
    }

    /// Validates each dot-separated segment of `name` as an [`Identifier`].
    pub fn new(name: &RawNamespacedIdentifier) -> Result<Self, IdentifierError> {
        let segments = name
            .segments()
            .map(|segment| Identifier::new(RawIdentifier::new(segment)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::from_segments(segments))
    }

    /// Splits `name` on `.` **without validating** the resulting segments.
    ///
    /// Prefer [`NamespacedIdentifier::new`]. This is the multi-segment counterpart
    /// of [`Identifier::new_unsafe_assume_valid`] and carries the same caveat: it is
    /// only for names that were validated on the way in and are being reconstructed
    /// from storage or from the wire.
    pub fn new_unsafe_assume_valid(name: &RawNamespacedIdentifier) -> Self {
        Self::from_segments(
            name.segments()
                .map(|segment| Identifier::new_unsafe_assume_valid(RawIdentifier::new(segment)))
                .collect(),
        )
    }

    pub fn segments(&self) -> &[Identifier] {
        &self.segments
    }

    /// The final segment, i.e. the name with any namespace prefix stripped.
    pub fn local_name(&self) -> &Identifier {
        self.segments.last().expect("NamespacedIdentifier is never empty")
    }

    /// Whether this name carries a namespace prefix.
    pub fn is_namespaced(&self) -> bool {
        self.segments.len() > 1
    }

    /// This name as a single [`Identifier`], or `None` if it carries a namespace.
    pub fn as_identifier(&self) -> Option<&Identifier> {
        match &*self.segments {
            [single] => Some(single),
            _ => None,
        }
    }

    /// Appends `path` to the end of the namespace portion of this path, before the local name.
    pub fn append_namespace(&self, path: &NamespacePath) -> Self {
        let (local, namespace) = self.segments.split_last().expect("never empty");
        Self::from_segments([namespace, path.segments(), std::slice::from_ref(local)].concat())
    }
}

impl From<Identifier> for NamespacedIdentifier {
    fn from(id: Identifier) -> Self {
        Self::from_segments(vec![id])
    }
}

impl FromIterator<Identifier> for NamespacedIdentifier {
    /// Panics if the iterator is empty.
    fn from_iter<I: IntoIterator<Item = Identifier>>(iter: I) -> Self {
        Self::from_segments(iter.into_iter().collect())
    }
}

impl From<NamespacedIdentifier> for RawNamespacedIdentifier {
    fn from(id: NamespacedIdentifier) -> Self {
        RawNamespacedIdentifier::new(id.joined)
    }
}

// Comparisons and hashing use the joined form. This is equivalent to comparing
// segment-wise, since '.' orders below every character valid in an identifier.
impl PartialEq for NamespacedIdentifier {
    fn eq(&self, other: &Self) -> bool {
        self.joined == other.joined
    }
}
impl Eq for NamespacedIdentifier {}
impl PartialOrd for NamespacedIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for NamespacedIdentifier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.joined.cmp(&other.joined)
    }
}
impl std::hash::Hash for NamespacedIdentifier {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Hash as `str` so `Equivalent<_> for str` map lookups keep working.
        (*self.joined).hash(state)
    }
}

impl std::fmt::Debug for NamespacedIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", &*self.joined)
    }
}

impl std::fmt::Display for NamespacedIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.joined)
    }
}

impl std::ops::Deref for NamespacedIdentifier {
    type Target = str;
    fn deref(&self) -> &str {
        &self.joined
    }
}

impl AsRef<str> for NamespacedIdentifier {
    fn as_ref(&self) -> &str {
        &self.joined
    }
}

/// A possibly-empty path of validated namespace [`Identifier`]s.
///
/// Displays as a dot-terminated prefix (`"lib."`, `"auth.baz."`, or `""` for the root),
/// matching how namespaced names are built by prepending the prefix to a local name.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NamespacePath(Vec<Identifier>);

impl NamespacePath {
    /// The root (empty) path.
    pub fn root() -> Self {
        Self(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn segments(&self) -> &[Identifier] {
        &self.0
    }

    /// This path extended with the namespace `ns`.
    pub fn child(&self, ns: Identifier) -> Self {
        let mut segments = self.0.clone();
        segments.push(ns);
        Self(segments)
    }

    /// The full name of an item named `last` under this path.
    pub fn join(&self, last: Identifier) -> NamespacedIdentifier {
        let mut segments = self.0.clone();
        segments.push(last);
        NamespacedIdentifier::from_segments(segments)
    }

    /// `name`, prefixed with this namespace, preserving `name`'s own segments.
    pub fn join_namespaced(&self, name: &NamespacedIdentifier) -> NamespacedIdentifier {
        let mut segments = self.0.clone();
        segments.extend(name.segments().iter().cloned());
        NamespacedIdentifier::from_segments(segments)
    }

    /// `name`, prefixed with this namespace.
    ///
    /// Unlike [`NamespacePath::join`], this takes an already-raw name. Index,
    /// constraint and sequence names are system-generated and stored raw, so they
    /// have no validated `Identifier` to join onto.
    pub fn join_raw(&self, name: &RawNamespacedIdentifier) -> RawNamespacedIdentifier {
        if self.is_empty() {
            return name.clone();
        }
        RawNamespacedIdentifier::new(format!("{self}{name}"))
    }

    /// `name` with this namespace's `"a.b."` prefix removed, or `None` if `name` does not
    /// carry it.
    ///
    /// This is the inverse of [`NamespacePath::join`] and friends, and is the correct way
    /// to recover a local name from a stored one. Splitting on the last `.` is *not*: a V9
    /// index, constraint or sequence name may itself contain dots (see the `wacky_names`
    /// test), so the final dot-separated segment is not necessarily the local name. Only
    /// the prefix this path actually knows about is removed.
    ///
    /// Borrows rather than allocating, so it is cheap enough to call per sub-object.
    pub fn strip_from<'a>(&self, name: &'a str) -> Option<&'a str> {
        let mut rest = name;
        for segment in &self.0 {
            rest = rest.strip_prefix(&**segment)?.strip_prefix('.')?;
        }
        Some(rest)
    }

    /// The segments joined with `sep` (e.g. `"/"` for a directory path).
    pub fn join_segments(&self, sep: &str) -> String {
        self.0.iter().map(|s| &**s).collect::<Vec<_>>().join(sep)
    }
}

impl std::fmt::Display for NamespacePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for segment in &self.0 {
            write!(f, "{segment}.")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn new(s: &str) -> Result<Identifier, IdentifierError> {
        Identifier::new(RawIdentifier::new(s))
    }

    #[test]
    fn strip_from_removes_only_the_known_prefix() {
        let root = NamespacePath::root();
        let lib = root.child(Identifier::for_test("lib"));
        let nested = lib.child(Identifier::for_test("auth"));

        // The root strips nothing, so a name comes back whole -- dots and all.
        assert_eq!(root.strip_from("my_table"), Some("my_table"));
        assert_eq!(root.strip_from("wacky.index()"), Some("wacky.index()"));

        assert_eq!(lib.strip_from("lib.my_table"), Some("my_table"));
        assert_eq!(nested.strip_from("lib.auth.my_table"), Some("my_table"));

        // Only the prefix this path knows about is removed: the remainder keeps its own
        // dots, which is the whole point -- V9 sub-object names may contain them.
        assert_eq!(lib.strip_from("lib.wacky.index()"), Some("wacky.index()"));

        // A name outside this namespace is not in it.
        assert_eq!(lib.strip_from("my_table"), None);
        assert_eq!(lib.strip_from("other.my_table"), None);
        assert_eq!(nested.strip_from("lib.my_table"), None);
        // A partial segment match is not a prefix match.
        assert_eq!(lib.strip_from("library.my_table"), None);
    }

    #[test]
    fn test_a_bunch_of_identifiers() {
        assert!(new("friends").is_ok());
        assert!(new("Oysters").is_ok());
        assert!(new("_hello").is_ok());
        assert!(new("bananas_there_").is_ok());
        assert!(new("Москва").is_ok());
        assert!(new("東京").is_ok());
        assert!(new("bees123").is_ok());

        assert!(new("").is_err());
        assert!(new("123bees").is_err());
        assert!(new("\u{200B}hello").is_err()); // zero-width space
        assert!(new(" hello").is_err());
        assert!(new("hello ").is_err());
        assert!(new("🍌").is_err()); // ;-; the unicode committee is no fun
        assert!(new("").is_err());
    }

    #[test]
    fn test_canonicalization() {
        assert!(new("_\u{0041}\u{030A}").is_err());
        // canonicalized version of the above.
        assert!(new("_\u{00C5}").is_ok());
    }

    proptest! {
        #[test]
        fn test_standard_ascii_identifiers(s in "[a-zA-Z_][a-zA-Z0-9_]*") {
            // Ha! Proptest will reliably find these.
            prop_assume!(!Identifier::is_reserved(&s));

            prop_assert!(new(&s).is_ok());
        }
    }
}
