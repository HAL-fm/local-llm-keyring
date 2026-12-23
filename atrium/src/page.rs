//! The page, as one string: it is served from the binary, so the image needs no data directory and
//! what a person sees is what was built.

/// The atrium: a board of the estate's wards and the leases out on them.
pub const PAGE: &str = include_str!("page.html");
