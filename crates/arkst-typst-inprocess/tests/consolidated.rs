//! Keep the Typst-heavy integration cases in one harness to avoid linking
//! the same dependencies into five executables. New standalone integration
//! targets remain discoverable by Cargo; extend these modules for related cases.

#[path = "consolidated/auto_page_break.rs"]
mod auto_page_break;
#[path = "consolidated/backend_integration.rs"]
mod backend_integration;
#[path = "consolidated/backend_parity.rs"]
mod backend_parity;
#[path = "consolidated/slides_backend_parity.rs"]
mod slides_backend_parity;
#[path = "consolidated/slides_pdf_contract.rs"]
mod slides_pdf_contract;
