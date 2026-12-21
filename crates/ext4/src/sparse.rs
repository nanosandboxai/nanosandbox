//! Keep unwritten image blocks sparse on the host file system. The OS calls
//! live in `nanosb_platform::sparse`.

pub use nanosb_platform::sparse::{copy_sparse, data_ranges, mark_sparse};
