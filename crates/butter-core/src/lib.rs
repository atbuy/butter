//! The core of Butter, a fast, Git-friendly HTTP client.
//!
//! This crate holds everything that isn't user interface: reading and writing
//! collection files, sending requests, variables and secrets. The desktop app
//! and the `butter` command are both built on it.

/// Butter's version, such as `0.1.0`. A release is named by its Git tag, so
/// whoever builds it says which it is with `BUTTER_VERSION`; other builds
/// are `dev`.
pub const VERSION: &str = match option_env!("BUTTER_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => "dev",
};

#[cfg(test)]
#[path = "../tests/support/docs_page.rs"]
mod docs_page;

pub mod agent;
pub mod assertions;
pub mod auth;
mod body_fields;
pub mod bru;
pub mod butter;
pub mod capture;
pub mod collection;
pub mod compare;
pub mod cookies;
pub mod dynamic;
pub mod example;
pub mod export;
pub mod git;
pub mod history;
pub mod http;
pub mod import;
pub mod json_format;
pub mod known;
pub mod local;
pub mod mock;
pub mod model;
pub mod prepare;
pub mod protect;
pub mod python;
pub mod runner;
pub mod script;
pub mod secret_check;
pub mod secrets;
pub mod sending;
pub mod snippet;
pub mod specification;
pub mod update;
pub mod url_params;
pub mod vars;
pub mod weak_tests;
pub mod xml_format;
pub mod yaml;
