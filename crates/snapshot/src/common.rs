use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read as _, Write as _},
    mem,
    num::NonZeroUsize,
    time::Instant,
};

use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::{
    compression::{CompressReader, CompressType},
    dir_trie::{o_excl, o_rdonly},
    lockfile::Lockfile,
};
use spacetimedb_lib::bsatn;
use spacetimedb_paths::{
    server::{SnapshotDirPath, SnapshotFilePath, SnapshotsPath},
    FromPathUnchecked as _,
};
use spacetimedb_primitives::TableId;
use spacetimedb_table::{
    blob_store::BlobHash,
    page_pool::PagePool,
    tiered::{BlobMap, ObjectKey, PageHash, SnapshotObjectReader},
};
use tempfile::NamedTempFile;

use crate::{
    v0, v1, v2, FileOrDirPath, ObjectType, ParentRepo, Snapshot, SnapshotError, SnapshotReadKindMetrics, TablePages,
    MAGIC, SNAPSHOT_DIR_EXT,
};

/// Offset into a bsatn-encoded snapshot manifest where the version number
/// starts.
///
/// The prefix `MAGIC, version` is expected to remain stable across manifest
/// format versions. `MAGIC` is an array, so bsatn will prepend a u32 length.
pub const VERSION_OFFSET: usize = size_of::<u32>() + MAGIC.len();

pub(crate) fn read_from_file(path: &SnapshotFilePath) -> Result<(blake3::Hash, Snapshot, CompressType), SnapshotError> {
    read_from_file_with_metrics(path).map(|(hash, snapshot, compress_type, _metrics)| (hash, snapshot, compress_type))
}

pub(crate) fn read_from_file_with_metrics(
    path: &SnapshotFilePath,
) -> Result<(blake3::Hash, Snapshot, CompressType, SnapshotReadKindMetrics), SnapshotError> {
    let read_start = Instant::now();
    let mut read_metrics = SnapshotReadKindMetrics {
        files: 1,
        ..Default::default()
    };
    let err_read_object = |cause| SnapshotError::read_object(ObjectType::Snapshot, path.0.clone(), cause);

    let snapshot_file = path.open_file(&o_rdonly()).map_err(err_read_object)?;
    read_metrics.disk_bytes = snapshot_file.metadata().map_err(err_read_object)?.len();
    let mut snapshot_file = CompressReader::new(snapshot_file)?;

    let (hash, manifest) = read_from_reader(&mut snapshot_file, Some(path), &mut read_metrics)?;
    read_metrics.read_time += read_start.elapsed();

    Ok((hash, manifest, snapshot_file.compress_type(), read_metrics))
}

pub(crate) fn read_from_reader(
    mut reader: impl io::Read,
    path: Option<&SnapshotFilePath>,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<(blake3::Hash, Snapshot), SnapshotError> {
    let source = || path.map(|p| p.0.to_owned());
    let read_object = |cause| SnapshotError::read_object(ObjectType::Snapshot, source(), cause);
    let hash_mismatch =
        |expected, computed| SnapshotError::hash_mismatch(ObjectType::Snapshot, expected, computed, source());
    let deserialize = |cause| SnapshotError::deserialize(ObjectType::Snapshot, source(), cause);
    let bad_version = |version| SnapshotError::bad_version(path.and_then(|p| p.snapshot_dir().tx_offset()), version);

    // The snapshot file is prefixed with the hash of the `Snapshot`'s BSATN.
    // Read that hash.
    let mut hash = [0; blake3::OUT_LEN];
    reader.read_exact(&mut hash).map_err(read_object)?;
    let hash = blake3::Hash::from_bytes(hash);

    // Figure out the version.
    //
    // TODO: The magic is validated in [Snapshot::read_snapshot], but we could
    // do it here already and avoid I/O.
    const HEADER_LEN: usize = VERSION_OFFSET + 1;
    let mut magic_and_version = [8; HEADER_LEN];
    reader.read_exact(&mut magic_and_version).map_err(read_object)?;
    let version = magic_and_version[VERSION_OFFSET];

    // Read the `Snapshot`'s BSATN and compute its hash.
    let mut snapshot_bsatn = magic_and_version.to_vec();
    reader.read_to_end(&mut snapshot_bsatn).map_err(read_object)?;
    let hash_start = Instant::now();
    let computed_hash = blake3::hash(&snapshot_bsatn);
    metrics.hash_time += hash_start.elapsed();

    // Compare the saved and computed hashes, and fail if they do not match.
    if hash != computed_hash {
        return Err(hash_mismatch(*hash.as_bytes(), *computed_hash.as_bytes()));
    }

    let manifest = match version {
        v0::SNAPSHOT_VERSION => {
            let manifest: v0::Snapshot = bsatn::from_slice(&snapshot_bsatn).map_err(deserialize)?;
            assert_eq!(manifest.version, v0::SNAPSHOT_VERSION);
            Ok(Snapshot::V0(manifest))
        }
        v1::SNAPSHOT_VERSION => bsatn::from_slice(&snapshot_bsatn)
            .map_err(deserialize)
            .map(Snapshot::V1),
        v2::SNAPSHOT_VERSION => bsatn::from_slice(&snapshot_bsatn)
            .map_err(deserialize)
            .map(Snapshot::V2),
        v => Err(bad_version(v)),
    }?;

    Ok((hash, manifest))
}

pub(crate) fn reconstruct_blob_store(
    blobs: impl Iterator<Item = (BlobHash, u64)>,
    repo: &(impl SnapshotObjectReader + ?Sized),
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<BlobMap, SnapshotError> {
    let mut blob_store = BlobMap::default();

    let mut buf = Vec::new();
    for (hash, uses) in blobs {
        let uses = usize::try_from(uses).expect("blob refcount exceeds native usize width");
        let mut reader = repo.object_reader(ObjectKey::from(hash))?;
        reader.read_to_end(&mut buf)?;

        metrics.disk_bytes += buf.len() as u64;

        // Compute the blob's hash.
        let hash_start = Instant::now();
        let computed_hash = BlobHash::hash_from_bytes(&buf);
        metrics.hash_time += hash_start.elapsed();

        // Compare the computed hash to the one recorded in the `Snapshot`,
        // and fail if they do not match.
        if hash != computed_hash {
            return Err(SnapshotError::hash_mismatch(
                ObjectType::Blob(hash),
                hash.data,
                computed_hash.data,
                None,
            ));
        }

        if let Some(uses) = NonZeroUsize::new(uses) {
            blob_store.insert_with_uses(&hash, uses, mem::take(&mut buf).into());
        } else {
            buf.clear();
        }
    }

    Ok(blob_store)
}

/// Reconstruct all the table data from `self`,
/// reading pages from files in the `object_repo`.
///
/// This method cannot construct [`Table`] objects
/// because doing so requires knowledge of the system tables' schemas
/// to compute the schemas of the user-defined tables
///
/// Fails if any object file referenced in `self` (as a page or large blob)
/// is missing or corrupted,
/// as detected by comparing the hash of its bytes to the hash recorded in `self`.
pub(crate) fn reconstruct_tables(
    tables: impl Iterator<Item = (TableId, impl Iterator<Item = Option<blake3::Hash>>)>,
    repo: &(impl SnapshotObjectReader + ?Sized),
    page_pool: &PagePool,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
    tables
        .map(|(id, slots)| Ok((id, reconstruct_one_table_pages(repo, slots, page_pool, metrics)?)))
        .collect()
}

/// Read all the pages referenced by `pages` from the `object_repo`.
///
/// A `None` value in the iterator denotes an absent page at that slot.
///
/// Fails if any of the pages files is missing or corrupted,
/// as detected by comparing the hash of its bytes to the hash listed in `pages`.
fn reconstruct_one_table_pages(
    repo: &(impl SnapshotObjectReader + ?Sized),
    pages: impl Iterator<Item = Option<blake3::Hash>>,
    page_pool: &PagePool,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<TablePages, SnapshotError> {
    let mut buf = Vec::new();
    pages
        .map(|maybe_present_page| {
            maybe_present_page
                .map(|hash| {
                    // Read the BSATN bytes of the on-disk page object.
                    // SAFETY: Manifest table entries contain page addresses.
                    // The content hash of the decoded page is checked below.
                    let key = unsafe { PageHash::from_blake3(hash) }.into();
                    let mut reader = repo.object_reader(key)?;
                    reader.read_to_end(&mut buf)?;

                    metrics.disk_bytes += buf.len() as u64;

                    // Deserialize the bytes into a `Page`.
                    let page = page_pool.take_deserialize_from(&buf);
                    buf.clear();
                    let page = page.map_err(|cause| SnapshotError::deserialize(ObjectType::Page(hash), None, cause))?;

                    // Compute the hash of the page.
                    let hash_start = Instant::now();
                    let computed_hash = page.content_hash();
                    metrics.hash_time += hash_start.elapsed();

                    // Compare the computed hash to the one recorded in the `Snapshot`,
                    // and fail if they do not match.
                    if hash != computed_hash {
                        return Err(SnapshotError::hash_mismatch(
                            ObjectType::Page(hash),
                            *hash.as_bytes(),
                            *computed_hash.as_bytes(),
                            None,
                        ));
                    }

                    Ok(page)
                })
                .transpose()
        })
        .collect()
}

pub(crate) fn write_snapshot_file(
    path: SnapshotFilePath,
    snapshot_bsatn: &[u8],
    overwrite: bool,
) -> Result<(), SnapshotError> {
    let snapshot_dir = path.snapshot_dir();

    let write = |file: &mut File| -> io::Result<()> {
        let hash = blake3::hash(snapshot_bsatn);
        file.write_all(hash.as_bytes())?;
        file.write_all(snapshot_bsatn)?;
        file.flush()?;
        file.sync_data()?;

        Ok(())
    };
    if overwrite {
        let mut tmp = NamedTempFile::new_in(&snapshot_dir.0)?;
        write(tmp.as_file_mut())?;
        tmp.persist(path).map_err(io::Error::other)?;
    } else {
        let mut snapshot_file = path.open_file(&o_excl())?;
        write(&mut snapshot_file)?;
    }

    FileOrDirPath::Dir(&snapshot_dir.0).sync_all()?;

    Ok(())
}

pub(crate) fn latest_snapshot_older_than(
    root: &SnapshotsPath,
    upper_bound: TxOffset,
) -> Result<Option<TxOffset>, SnapshotError> {
    all_snapshots(root).map(|iter| iter.filter(|&tx_offset| tx_offset <= upper_bound).max())
}

pub(crate) fn all_snapshots(root: &SnapshotsPath) -> Result<impl Iterator<Item = TxOffset> + use<>, SnapshotError> {
    Ok(root
        // Item = Result<DirEntry>
        .read_dir()?
        // Item = DirEntry
        .filter_map(Result::ok)
        // Item = PathBuf
        .map(|dirent| dirent.path())
        // Ignore entries not shaped like snapshot directories.
        .filter(|path| path.extension() == Some(OsStr::new(SNAPSHOT_DIR_EXT)))
        // Ignore entries whose lockfile still exists.
        .filter(|path| !Lockfile::lock_path(path).exists())
        // Parse each entry's TxOffset from the file name; ignore unparsable.
        // Also ignore if the snapshot file doesn't exists.
        // This can happen on incomplete transfers, or if something went
        // wrong during creation.
        // Item = TxOffset
        .filter_map(|path| {
            let offset = TxOffset::from_str_radix(path.file_stem()?.to_str()?, 10).ok()?;
            let snapshot_file = SnapshotDirPath::from_path_unchecked(path).snapshot_file(offset);
            if !snapshot_file.0.exists() {
                None
            } else {
                Some(offset)
            }
        }))
}

pub(crate) fn parent_repo(dir: &SnapshotDirPath) -> Result<Option<ParentRepo>, SnapshotError> {
    // At offset zero there cannot be a preceding manifest.
    let before = match dir.tx_offset() {
        Some(0) => return Ok(None),
        Some(offset) => offset - 1,
        None => TxOffset::MAX,
    };
    let root = dir.snapshots();
    let Some(offset) = latest_snapshot_older_than(&root, before)? else {
        return Ok(None);
    };

    let parent_dir = root.snapshot_dir(offset);
    let (parent_snapshot, _) = Snapshot::read_from_file(&parent_dir.snapshot_file(offset))?;
    let parent_repo = parent_snapshot.into_parent_repo(&parent_dir)?;

    Ok(Some(parent_repo))
}
