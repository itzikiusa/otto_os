//! otto-issues integration tests consolidated into a single test binary.

#[path = "confluence_tls.rs"]
mod confluence_tls;
#[path = "linear_client.rs"]
mod linear_client;
#[path = "md_adf_golden.rs"]
mod md_adf_golden;
#[path = "md_storage_golden.rs"]
mod md_storage_golden;
#[path = "router.rs"]
mod router;
