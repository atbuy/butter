//! The core of Butter, a fast, Git-friendly HTTP client.
//!
//! This crate holds everything that isn't user interface: reading and writing
//! collection files, sending requests, variables and secrets. The desktop app
//! and the `butter` command are both built on it.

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
pub mod local;
pub mod model;
pub mod prepare;
pub mod python;
pub mod runner;
pub mod script;
pub mod secret_check;
pub mod secrets;
pub mod sending;
pub mod snippet;
pub mod url_params;
pub mod vars;
pub mod yaml;
