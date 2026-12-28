//! Review tiers, as `AGENTS.md` defines them: a path's tier comes from the
//! nearest `.deep` or `.vibe` marker in its directory or above it.

use std::fs;
use std::path::Path;

/// Review tiers, ordered so that a lower tier compares less. Vibe is the
/// lowest, because it gets the least review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Vibe,
    Core,
    Deep,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Vibe => "vibe",
            Tier::Core => "core",
            Tier::Deep => "deep",
        }
    }
}

/// The tier of `dir`, a path relative to the repository checkout at `root`. It
/// comes from the nearest `.deep` or `.vibe` marker in `dir` or a directory
/// above it, and is Core if there is none. `dir` itself need not exist.
pub fn tier_of(root: &Path, dir: &Path) -> Tier {
    assert!(
        dir.is_relative(),
        "tier_of takes a path relative to the repository root"
    );
    for ancestor in dir.ancestors() {
        let deep = is_marker(&root.join(ancestor).join(".deep"));
        let vibe = is_marker(&root.join(ancestor).join(".vibe"));
        assert!(
            !(deep && vibe),
            "{} has both a .deep and a .vibe marker",
            ancestor.display()
        );
        if deep {
            return Tier::Deep;
        }
        if vibe {
            return Tier::Vibe;
        }
    }
    Tier::Core
}

/// Markers are symlinks to a style doc. `symlink_metadata` rather than
/// `exists`, because a link broken by moving a crate to a different depth is
/// still a marker, and must not silently turn the crate into Core.
fn is_marker(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}
