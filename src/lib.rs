//! isolith: a userspace ISO image toolkit.
//!
//! The library is deliberately free of Android and CLI details so the same
//! parser can back the `isolith` binary on Termux and the uDroid Android app.

pub mod image;
pub mod inspect;
pub mod plan;

pub use image::{Entry, FoundEntry, IsoImage, clean_path};
pub use inspect::{InspectReport, RootfsCandidate, VolumeInfo, inspect};
pub use plan::{Plan, PlanMember, plan};
