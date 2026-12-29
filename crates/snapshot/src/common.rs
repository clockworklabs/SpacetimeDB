use std::{
    collections::BTreeMap, ffi::OsStr, fs::{self, File}, io::{self, Write as _}, marker::PhantomData, num::NonZeroUsize, time::Instant,
};

use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::{
    compression::{CompressReader, CompressType},
    dir_trie::{o_excl, o_rdonly, CountCreated, DirTrie},
    lockfile::Lockfile,
};
use spacetimedb_lib::bsatn;
use spacetimedb_paths::{
    server::{SnapshotDirPath, SnapshotFilePath, SnapshotsPath},
    FromPathUnchecked as _,
};
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{Deserialize, Serialize};
use spacetimedb_table::{
    blob_store::BlobHash, indexes::RowPointer, page::Page, page_pool::PagePool, table::Table, table_index::{IndexPageHash, TableIndex}, tiered::{BlobMap, BlobScan},
};
use tempfile::NamedTempFile;

use crate::{
    BlobEntry, FileOrDirPath, MAGIC, ObjectType, ParentRepo, SNAPSHOT_DIR_EXT, Snapshot, SnapshotError, SnapshotReadKindMetrics, TableEntry, TablePages, ZERO_HASH_DENOTING_ABSENT_PAGE, v0, v1,
};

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
    // A snapshot file doesn't have a header per-se, but let's pretend the magic
    // and the version numbers are the header. Since `MAGIC` is an array, bsatn
    // prefixes it with a length (u32 le). The version number is a single byte.
    //
    // TODO: The magic is validated in [Snapshot::read_snapshot], but we could
    // do it here already and avoid I/O.
    const HEADER_LEN: usize = 4 + MAGIC.len() + 1;
    let mut magic_and_version = [8; HEADER_LEN];
    reader.read_exact(&mut magic_and_version).map_err(read_object)?;
    let version = magic_and_version[HEADER_LEN - 1];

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
        v => Err(bad_version(v)),
    }?;

    Ok((hash, manifest))
}

pub(crate) fn reconstruct_blob_store(
    blobs: &[BlobEntry],
    repo: &DirTrie,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<BlobMap, SnapshotError> {
    let mut blob_store = BlobMap::default();

    for BlobEntry { hash, uses } in blobs {
        // Read the bytes of the blob object.
        let (buf, disk_bytes) = read_object_with_disk_bytes(repo, &hash.data, ObjectType::Blob(*hash))?;
        metrics.disk_bytes += disk_bytes;

        // Compute the blob's hash.
        let hash_start = Instant::now();
        let computed_hash = BlobHash::hash_from_bytes(&buf);
        metrics.hash_time += hash_start.elapsed();

        // Compare the computed hash to the one recorded in the `Snapshot`,
        // and fail if they do not match.
        if *hash != computed_hash {
            return Err(SnapshotError::hash_mismatch(
                ObjectType::Blob(*hash),
                hash.data,
                computed_hash.data,
                repo.root().to_path_buf(),
            ));
        }

        if let Some(uses) = NonZeroUsize::new(*uses as usize) {
            blob_store.insert_with_uses(hash, uses, buf.into());
        }
    }

    Ok(blob_store)
}

fn read_object_with_disk_bytes(
    repo: &DirTrie,
    file_id: &[u8; blake3::OUT_LEN],
    ty: ObjectType,
) -> Result<(Vec<u8>, u64), SnapshotError> {
    let source_repo = || repo.root().to_path_buf();
    let disk_bytes = fs::metadata(repo.file_path(file_id))
        .map_err(|cause| SnapshotError::read_object(ty, source_repo(), cause))?
        .len();
    let buf = repo
        .read_entry(file_id)
        .map_err(|cause| SnapshotError::read_object(ty, source_repo(), cause))?;
    Ok((buf, disk_bytes))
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
    tables: &[TableEntry],
    repo: &DirTrie,
    page_pool: &PagePool,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
    tables
        .iter()
        .map(|tbl| reconstruct_one_table(repo, tbl, page_pool, metrics))
        .collect()
}

fn reconstruct_one_table(
    repo: &DirTrie,
    TableEntry { table_id, pages }: &TableEntry,
    page_pool: &PagePool,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<(TableId, TablePages), SnapshotError> {
    Ok((*table_id, reconstruct_one_table_pages(repo, pages, page_pool, metrics)?))
}

/// Read all the pages referenced by `pages` from the `object_repo`.
///
/// Fails if any of the pages files is missing or corrupted,
/// as detected by comparing the hash of its bytes to the hash listed in `pages`.
fn reconstruct_one_table_pages(
    repo: &DirTrie,
    pages: &[blake3::Hash],
    page_pool: &PagePool,
    metrics: &mut SnapshotReadKindMetrics,
) -> Result<TablePages, SnapshotError> {
    pages
        .iter()
        .map(|hash| {
            if *hash == ZERO_HASH_DENOTING_ABSENT_PAGE {
                Ok(None)
            } else {
                // Read the BSATN bytes of the on-disk page object.
                let (buf, disk_bytes) = read_object_with_disk_bytes(repo, hash.as_bytes(), ObjectType::Page(*hash))?;
                metrics.disk_bytes += disk_bytes;

                // Deserialize the bytes into a `Page`.
                let page = page_pool.take_deserialize_from(&buf);
                let page = page.map_err(|cause| {
                    SnapshotError::deserialize(ObjectType::Page(*hash), repo.root().to_path_buf(), cause)
                })?;

                // Compute the hash of the page.
                let hash_start = Instant::now();
                let computed_hash = page.content_hash();
                metrics.hash_time += hash_start.elapsed();

                // Compare the computed hash to the one recorded in the `Snapshot`,
                // and fail if they do not match.
                if *hash != computed_hash {
                    return Err(SnapshotError::hash_mismatch(
                        ObjectType::Page(*hash),
                        *hash.as_bytes(),
                        *computed_hash.as_bytes(),
                        repo.root().to_path_buf(),
                    ));
                }

                Ok::<Option<Box<Page>>, SnapshotError>(Some(page))
            }
        })
        .collect()
}

pub(crate) fn write_blobs<'a>(
    repo: &DirTrie,
    parent: Option<&DirTrie>,
    mut on_write: impl FnMut(BlobEntry),
    counter: &mut CountCreated,
    blobs: BlobScan<'a>,
) -> Result<(), SnapshotError> {
    let io_error = |hash, cause| SnapshotError::WriteObject {
        ty: ObjectType::Blob(hash),
        dest_repo: repo.root().to_path_buf(),
        source_repo: parent.map(|src| src.root().to_path_buf()),
        cause,
    };
    for blob in blobs.iter() {
        repo.hardlink_or_write(
            parent,
            &blob.hash.data,
            || blob.data().map_err(io::Error::other),
            counter,
        )
        .map_err(|e| io_error(blob.hash, e))?;
        on_write(BlobEntry {
            hash: blob.hash,
            uses: blob.uses.get() as u32,
        });
    }

    Ok(())
}

pub(crate) fn write_tables<'a>(
    repo: &DirTrie,
    parent: Option<&DirTrie>,
    mut on_write: impl FnMut(TableEntry),
    counter: &mut CountCreated,
    tables: impl Iterator<Item = &'a mut Table>,
) -> Result<(), SnapshotError> {
    for table in tables {
        let mut pages = Vec::new();
        for page in table.iter_pages_with_hashes() {
            let hash = match page? {
                None => ZERO_HASH_DENOTING_ABSENT_PAGE,
                Some((hash, page)) => {
                    let page = page.read();
                    debug_assert!(page.unmodified_hash().copied() == Some(hash));

                    repo.hardlink_or_write(
                        parent,
                        hash.as_bytes(),
                        || bsatn::to_vec(&*page).map_err(io::Error::other),
                        counter,
                    )
                    .map_err(|cause| SnapshotError::WriteObject {
                        ty: ObjectType::Page(hash),
                        dest_repo: repo.root().to_path_buf(),
                        source_repo: parent.map(|src| src.root().to_path_buf()),
                        cause,
                    })?;

                    hash
                }
            };

            pages.push(hash);
        }

        on_write(TableEntry {
            table_id: table.schema.table_id,
            pages,
        });
    }

    Ok(())
}



#[derive(Debug, Serialize, Deserialize)]
struct IndexKey {
    key: Box<[u8]>,
    row: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct PointerMapKey {
    row_hash: u64,
    row: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Child<PhysicalKey> {
    first_key: PhysicalKey,
    page: IndexPageHash,
}

#[derive(Debug)]
enum RunPage<PhysicalKey> {
    Leaf(PageItems<PhysicalKey>),
    Directory(PageItems<Child<PhysicalKey>>),
}

const MAX_SIZE: u32 = 64 * 1024;
impl <PhysicalKey>RunPage<PhysicalKey> {

    fn new(index: &mut TableIndex) -> Self {
        let mut page: PageBuilder = <_>::default();
        let mut offset = 0;

        for (key, ptr) in index.iter_with_keys() {
            encode(key);
        }


        todo!();

    }
}

struct IndexRef {
    key: Vec<u8>,
    ptr: RowPointer,
}

#[derive(Default)]
struct PageBuilder {
    offsets: Vec<u32>,
    bytes: Vec<u8>,
}


#[derive(Debug)]
struct PageItems<Item> {
    offsets: Box<[u32]>,
    bytes: Box<[u8]>,
    _phantom: PhantomData<Item>
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct PageItemsEncoded {
    offsets: Box<[u32]>,
    bytes: Box<[u8]>,
}

pub(crate) fn write_indexes<'a>(
    repo: &DirTrie,
    tables: impl Iterator<Item = &'a mut Table>
    ) -> Result<(), SnapshotError> {

    for table in tables.filter(|t| t.is_tiered()) {
        let indexes = &mut table.indexes;
        for (index_id, index) in indexes {
            if index.unmodified_run().is_none() {
                let page = RunPage::new(index);

            }
        }

    }

    Ok(())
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
