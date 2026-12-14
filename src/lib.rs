//! isolith: a userspace ISO image toolkit.
//!
//! The library is deliberately free of Android and CLI details so the same
//! parser can back the `isolith` binary on Termux and the uDroid Android app.

pub mod ext4;
pub mod image;
pub mod inspect;
pub mod plan;
pub mod squashfs;

pub use image::{Entry, ExtractStats, FoundEntry, IsoImage, SessionSelection, clean_path};
pub use inspect::{InspectReport, RootfsCandidate, VolumeInfo, inspect};
pub use plan::{Plan, PlanMember, plan, plan_with_source};
