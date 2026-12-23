use std::{
    cmp,
    fmt::{self, Debug},
    io::{self, Seek as _, SeekFrom, Write as _},
    iter,
    ops::Range,
};

use log::{debug, info};
use pretty_assertions::assert_matches;
use spacetimedb_fs_utils::compression::CompressionStats;
use spacetimedb_paths::{server::CommitLogDir, FromPathUnchecked};

use crate::{
    commitlog, payload,
    repo::{self, Repo, SegmentLen},
    segment::{self, FileLike},
    tests::helpers::{enable_logging, fill_log_with},
    Commit, Options, TxOffset, DEFAULT_LOG_FORMAT_VERSION,
};

#[test]
#[should_panic(expected = "failed to flush segment")]
fn panics_on_partial_write() {
    enable_logging();

    let mut log = open_log::<[u8; 32]>(ShortMem::new(800));
    for i in 0..20 {
        info!("commit {i}");
        log.commit([(i, [b'z'; 32])]).expect("unexpected `Err` result");
    }
}

#[test]
#[should_panic(expected = "failed to write commit")]
fn panics_on_partial_buffer_write() {
    enable_logging();

    let mut log = open_log_with_options::<[u8; 32]>(
        ShortMem::new(800),
        Options {
            max_segment_size: 1024,
            write_buffer_size: 64,
            ..<_>::default()
        },
    );
    for i in 0..20 {
        info!("commit {i}");
        log.commit([(i, [b'z'; 32])]).expect("unexpected `Err` result");
    }
}

fn fill_log(mut log: commitlog::Generic<ShortMem, [u8; 32]>, range: Range<TxOffset>) {
    debug!("writing range {range:?}");

    let end = range.end;
    for i in range {
        info!("commit {i}");
        log.commit([(i, [b'z'; 32])]).unwrap();
    }
    log.flush().unwrap();

    // Try to write one more, which should fail.
    log.commit([(end, [b'x'; 32])]).unwrap();
    assert_matches!(
        log.flush(),
        Err(e) if e.kind() == io::ErrorKind::StorageFull
    );
}

/// Tests that, when a partial write occurs, we can read all flushed commits
/// up until the faulty one.
#[test]
fn read_log_up_to_partial_write() {
    enable_logging();

    const MAX_SEGMENT_SIZE: usize = 800;
    const TXDATA_SIZE: usize = 32;
    const COMMIT_SIZE: usize = Commit::FRAMING_LEN + TXDATA_SIZE;
    const TOTAL_TXS: usize = MAX_SEGMENT_SIZE / COMMIT_SIZE;

    let repo = ShortMem::new(MAX_SEGMENT_SIZE as u64);
    fill_log(open_log::<[u8; TXDATA_SIZE]>(repo.clone()), 0..(TOTAL_TXS as u64));

    let txs = commitlog::transactions_from(
        repo,
        DEFAULT_LOG_FORMAT_VERSION,
        0,
        &payload::ArrayDecoder::<TXDATA_SIZE>,
    )
    .unwrap()
    .map(Result::unwrap)
    .count();

    assert_eq!(txs, TOTAL_TXS,);
}

/// Tests:
///
/// - fill log until a partial write occurs
/// - corrupt the last successfully written commit
/// - fill log until a partial write occurs
///
/// The log should detect the corrupt commit, create a fresh segment, and write
/// the second batch until ENOSPC. Traversal should work.
#[test]
fn reopen_with_corrupt_last_commit() {
    enable_logging();

    const MAX_SEGMENT_SIZE: usize = 800;
    const TXDATA_SIZE: usize = 32;
    const COMMIT_SIZE: usize = Commit::FRAMING_LEN + TXDATA_SIZE;
    const TXS_PER_SEGMENT: u64 = (MAX_SEGMENT_SIZE / COMMIT_SIZE) as u64;
    const TOTAL_TXS: u64 = (TXS_PER_SEGMENT * 2) - 1;

    let repo = ShortMem::new(MAX_SEGMENT_SIZE as u64);

    // Fill with as many txs as possible until ENOSPC.
    fill_log(open_log::<[u8; TXDATA_SIZE]>(repo.clone()), 0..TXS_PER_SEGMENT);

    // Invalidate the checksum of the last commit.
    let last_segment_offset = repo.existing_offsets().unwrap().last().copied().unwrap();
    let last_commit: Commit = repo::open_segment_reader(&repo, DEFAULT_LOG_FORMAT_VERSION, last_segment_offset)
        .unwrap()
        .commits()
        .map(Result::unwrap)
        .last()
        .unwrap()
        .into();
    {
        let mut last_segment = repo.open_segment_writer(last_segment_offset).unwrap();
        let pos = last_segment.len() - last_commit.encoded_len() + 1;
        last_segment.modify_byte_at(pos, |_| 255);
    }

    // Write a second batch, starting with the offset of the corrupt commit.
    fill_log(
        open_log::<[u8; TXDATA_SIZE]>(repo.clone()),
        last_commit.min_tx_offset..TOTAL_TXS,
    );

    let txs = commitlog::transactions_from(
        repo,
        DEFAULT_LOG_FORMAT_VERSION,
        0,
        &payload::ArrayDecoder::<TXDATA_SIZE>,
    )
    .unwrap()
    .map(Result::unwrap)
    .count();

    assert_eq!(txs as u64, TOTAL_TXS);
}

/// Edge case surfaced in production:
///
/// If the first commit in the last segment is corrupt, creating a new segment
/// would fail because the `tx_range` is the same as the corrupt segment.
///
/// We don't automatically recover from that, but test that `open` returns an
/// error providing some context.
#[test]
fn first_commit_in_last_segment_corrupt() {
    enable_logging();

    let repo = repo::Memory::unlimited();
    let options = Options {
        max_segment_size: 512,
        ..<_>::default()
    };
    {
        let mut log = commitlog::Generic::open(repo.clone(), options).unwrap();
        fill_log_with(&mut log, iter::once([b'x'; 64]).cycle().take(9));
    }
    let segments = repo.existing_offsets().unwrap();
    assert_eq!(2, segments.len(), "repo should contain 2 segments");

    {
        let mut last_segment = repo.open_segment_writer(*segments.last().unwrap()).unwrap();
        last_segment.modify_bytes_at(segment::Header::LEN + 1.., |data| data.fill(0));
    }

    let error = commitlog::committed_meta(&repo).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let message = error.to_string();
    assert!(message.contains("first commit in the most recent segment is corrupt"));
    assert!(message.contains("commit at byte position 10: checksum mismatch"));
    assert_matches!(
        commitlog::Generic::<_, [u8; 64]>::open(repo, options),
        Err(e) if e.kind() == io::ErrorKind::InvalidData,
    );
}

fn temp_repo() -> (tempfile::TempDir, repo::Fs) {
    let root = tempfile::tempdir().unwrap();
    let path = CommitLogDir::from_path_unchecked(root.path());
    (root, repo::Fs::new(path, None).unwrap())
}

fn rotate_after_two_commits() -> Options {
    Options {
        max_segment_size: 180, // Rotate after two 90-byte commits.
        offset_index_interval_bytes: std::num::NonZeroU64::new(90).unwrap(),
        ..<_>::default()
    }
}

#[test]
fn reopen_zero_filled_first_commit() {
    let options = rotate_after_two_commits();
    for next in [0, 2] {
        for padding in [22, 1, 21, 25, 26, 90, 4086, 8193] {
            let (_root, repo) = temp_repo();
            let open = || commitlog::Generic::<_, [u8; 64]>::open(&repo, options);
            fill_log_with(&mut open().unwrap(), (0..next).map(|i| [i as u8; 64]));

            // Model an extended file whose first commit never reached disk.
            let end = segment::Header::LEN as u64 + padding;
            {
                let mut file = repo.open_segment_writer(next).unwrap();
                assert_eq!(file.segment_len().unwrap(), segment::Header::LEN as u64);
                file.seek(SeekFrom::Start(end - 1)).unwrap();
                file.write_all(&[1]).unwrap();
                file.sync_all().unwrap();
            }
            // Even a single non-zero byte at the end rules out empty padding.
            let history = commitlog::committed_meta(&repo);
            assert!(history.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData));
            assert_matches!(open(), Err(e) if e.kind() == io::ErrorKind::InvalidData);
            {
                let mut file = repo.open_segment_writer(next).unwrap();
                file.seek(SeekFrom::Start(end - 1)).unwrap();
                file.write_all(&[0]).unwrap();
                file.sync_all().unwrap();
            }

            // Standalone opens history before it opens the writer.
            let size = repo.open_segment_reader(next).unwrap().segment_len().unwrap();
            let offsets = repo.existing_offsets().unwrap();
            let meta = commitlog::committed_meta(&repo).expect("reading zero-filled tail");
            assert_eq!(
                meta.map(|m| m.metadata().tx_range.clone()),
                (next > 0).then_some(0..next)
            );
            assert_eq!(repo.existing_offsets().unwrap(), offsets);
            assert_eq!(repo.open_segment_reader(next).unwrap().segment_len().unwrap(), size);

            let mut log = open().expect("could not resume after a zero-filled first commit");
            assert_eq!(repo.existing_offsets().unwrap(), [0]);
            assert_eq!(log.max_committed_offset(), next.checked_sub(1));
            log.commit([(next, [next as u8; 64])]).unwrap();
            log.flush().unwrap();
            log.sync();
            drop(log);

            let log = open().unwrap();
            let records = log.transactions_from(0, &payload::ArrayDecoder::<64>);
            assert!(records
                .map(Result::unwrap)
                .map(|tx| (tx.offset, tx.txdata))
                .eq((0..=next).map(|i| (i, [i as u8; 64]))));
        }
    }
}

#[test]
fn reopen_zero_filled_first_commit_without_index_support() {
    for log_format_version in [0, 1] {
        let options = Options {
            log_format_version,
            ..<_>::default()
        };
        let repo = repo::Memory::unlimited();
        let open = || commitlog::Generic::<_, [u8; 64]>::open(&repo, options);
        let header = segment::Header {
            log_format_version,
            ..<_>::default()
        };
        repo.create_segment(0, header).unwrap().write_all(&[0; 90]).unwrap();
        assert!(commitlog::committed_meta(&repo).unwrap().is_none());
        assert_eq!(open().unwrap().max_committed_offset(), None);
        assert_eq!(repo.open_segment_reader(0).unwrap().segment_len().unwrap(), 10);
    }
}

#[test]
fn zero_filled_first_commit_requires_valid_header() {
    for pos in [8, 9, 0, 6, 7] {
        let repo = repo::Memory::unlimited();
        let mut file = repo.create_segment(0, segment::Header::default()).unwrap();
        file.write_all(&[0; 90]).unwrap();
        file.modify_byte_at(pos, |_| 2);
        drop(file);
        let history = commitlog::committed_meta(&repo);
        assert!(history.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData));
        let log = commitlog::Generic::<_, [u8; 64]>::open(&repo, Options::default());
        assert_matches!(log, Err(e) if e.kind() == io::ErrorKind::InvalidData);
        assert_eq!(repo.open_segment_reader(0).unwrap().segment_len().unwrap(), 100);
    }
}

#[test]
fn empty_tail_after_damaged_commit() {
    let (_root, repo) = temp_repo();
    let options = Options {
        max_segment_size: 180,
        ..<_>::default()
    };
    let open = || commitlog::Generic::<_, [u8; 64]>::open(&repo, options);
    fill_log_with(&mut open().unwrap(), [[1; 64], [2; 64]]);
    assert_eq!(repo.existing_offsets().unwrap(), [0, 2]);
    // Truncate the second checksum, leaving a valid prefix and a header-only tail.
    repo.open_segment_writer(0).unwrap().set_len(189).unwrap();
    let meta = commitlog::committed_meta(&repo).unwrap().unwrap();
    assert_eq!(meta.metadata().tx_range, 0..1);
    let log = open().unwrap();
    assert_eq!(log.max_committed_offset(), Some(0));
    log.fold_transactions_from(0, payload::ArrayDecoder::<64>).unwrap();
}

#[test]
fn multiple_empty_segments_report_prefix() {
    let (_root, repo) = temp_repo();
    let mut log = commitlog::Generic::open(&repo, rotate_after_two_commits()).unwrap();
    fill_log_with(&mut log, [[1u8; 64], [2; 64]]);
    drop(log);
    repo.create_segment(3, segment::Header::default()).unwrap();
    assert_eq!(repo.existing_offsets().unwrap(), [0, 2, 3]);
    let meta = commitlog::committed_meta(&repo).unwrap().unwrap();
    assert_eq!(meta.metadata().tx_range, 0..2);
    assert!(matches!(meta, commitlog::CommittedMeta::Prefix { .. }));
}

#[test]
fn reject_zero_filled_previous_segment() {
    let repo = repo::Memory::unlimited();
    repo.create_segment(0, segment::Header::default())
        .unwrap()
        .write_all(&[0; 90])
        .unwrap();
    repo.create_segment(1, segment::Header::default()).unwrap();
    let history = commitlog::committed_meta(&repo);
    assert!(history.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData));
    let log = commitlog::Generic::<_, [u8; 64]>::open(&repo, Options::default());
    assert_matches!(log, Err(e) if e.kind() == io::ErrorKind::InvalidData);
    // A retry must not mistake the damaged segment for the newest one.
    assert_eq!(repo.existing_offsets().unwrap(), [0, 1]);
}

#[test]
fn reject_zero_filled_indexed_segment() {
    let (root, repo) = temp_repo();
    let options = rotate_after_two_commits();
    let open = || commitlog::Generic::<_, [u8; 64]>::open(&repo, options);
    fill_log_with(&mut open().unwrap(), [[1; 64]; 3]);
    let entry = || repo.get_offset_index(2).unwrap().key_lookup(2).unwrap();
    let header = segment::Header::LEN as u64;
    assert_eq!(entry(), (2, header));
    {
        let file = repo.open_segment_writer(2).unwrap();
        file.set_len(header).unwrap();
        file.set_len(header + 90).unwrap();
        file.sync_all().unwrap();
    }

    // Temporarily make the index impossible to open as a file, then retry.
    let path = CommitLogDir::from_path_unchecked(root.path()).index(2);
    let saved = path.0.with_extension("saved");
    std::fs::rename(&path.0, &saved).unwrap();
    std::fs::create_dir(&path.0).unwrap();
    let kind = repo.get_offset_index(2).err().unwrap().kind();
    assert!(commitlog::committed_meta(&repo).is_err_and(|e| e.kind() == kind));
    assert_matches!(open(), Err(e) if e.kind() == kind);
    std::fs::remove_dir(&path.0).unwrap();
    std::fs::rename(saved, path.0).unwrap();

    assert_matches!(open(), Err(e) if e.kind() == io::ErrorKind::InvalidData);
    let history = commitlog::committed_meta(&repo);
    assert!(history.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData));
    assert_eq!(repo.existing_offsets().unwrap(), [0, 2]);
    assert_eq!(repo.open_segment_reader(2).unwrap().segment_len().unwrap(), header + 90);
    assert_eq!(entry(), (2, header));
}

fn open_log<T>(repo: ShortMem) -> commitlog::Generic<ShortMem, T> {
    open_log_with_options(
        repo,
        Options {
            max_segment_size: 1024,
            ..Options::default()
        },
    )
}

fn open_log_with_options<T>(repo: ShortMem, options: Options) -> commitlog::Generic<ShortMem, T> {
    commitlog::Generic::open(repo, options).unwrap()
}

const ENOSPC: i32 = 28;

/// Wrapper around [`mem::Segment`] which causes a partial [`io::Write::write`]
/// if and when the size of the underlying buffer exceeds a max length.
#[derive(Debug)]
struct ShortSegment {
    inner: repo::mem::Segment,
    max_len: u64,
}

impl ShortSegment {
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn modify_byte_at(&mut self, pos: usize, f: impl FnOnce(u8) -> u8) {
        self.inner.modify_byte_at(pos, f);
    }
}

impl SegmentLen for ShortSegment {
    fn segment_len(&mut self) -> io::Result<u64> {
        self.inner.segment_len()
    }
}

impl FileLike for ShortSegment {
    fn fsync(&mut self) -> std::io::Result<()> {
        self.inner.fsync()
    }

    fn ftruncate(&mut self, tx_offset: u64, size: u64) -> std::io::Result<()> {
        self.inner.ftruncate(tx_offset, size)
    }

    #[cfg(feature = "fallocate")]
    fn fallocate(&mut self, size: u64) -> io::Result<()> {
        self.inner.fallocate(size)
    }
}

impl io::Write for ShortSegment {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let pos = self.inner.stream_position()?;
        debug!("pos={} max_len={} buf-len={}", pos, self.max_len, buf.len());
        if pos + buf.len() as u64 > self.max_len {
            let max = cmp::min(1, (self.max_len - pos) as usize);
            let n = self.inner.write(&buf[..max])?;
            debug!("partial write {}/{}", n, buf.len());
            return Err(io::Error::from_raw_os_error(ENOSPC));
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl io::Read for ShortSegment {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl io::Seek for ShortSegment {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// Wrapper around [`repo::Memory`] which causes partial (or: short) writes.
#[derive(Debug, Clone)]
struct ShortMem {
    inner: repo::Memory,
    max_len: u64,
}

impl ShortMem {
    pub fn new(max_len: u64) -> Self {
        Self {
            inner: repo::Memory::new(max_len * 4096),
            max_len,
        }
    }
}

impl fmt::Display for ShortMem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.inner, f)
    }
}

impl Repo for ShortMem {
    type SegmentWriter = ShortSegment;
    type SegmentReader = repo::mem::ReadOnlySegment;

    fn create_segment(&self, offset: u64, header: segment::Header) -> io::Result<Self::SegmentWriter> {
        self.inner.create_segment(offset, header).map(|inner| ShortSegment {
            inner,
            max_len: self.max_len,
        })
    }

    fn open_segment_writer(&self, offset: u64) -> io::Result<Self::SegmentWriter> {
        self.inner.open_segment_writer(offset).map(|inner| ShortSegment {
            inner,
            max_len: self.max_len,
        })
    }

    fn open_segment_reader(&self, offset: u64) -> io::Result<Self::SegmentReader> {
        self.inner.open_segment_reader(offset)
    }

    fn remove_segment(&self, offset: u64) -> io::Result<()> {
        self.inner.remove_segment(offset)
    }

    fn compress_segment_with(&self, offset: u64, f: impl repo::CompressOnce) -> io::Result<CompressionStats> {
        self.inner.compress_segment_with(offset, f)
    }

    fn existing_offsets(&self) -> io::Result<Vec<u64>> {
        self.inner.existing_offsets()
    }
}
