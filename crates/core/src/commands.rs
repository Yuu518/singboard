#[cfg(any(target_os = "android", test))]
#[path = "commands/android/config.rs"]
pub mod config;
#[cfg(any(target_os = "android", test))]
#[path = "commands/update/android_files.rs"]
mod android_files;
pub mod ip_lookup;
pub mod network;
pub mod rule_lookup;
mod ruleset;
#[cfg(any(target_os = "android", test))]
#[path = "commands/android/service.rs"]
pub mod service;
pub mod srs;
#[cfg(target_os = "android")]
pub mod update;

#[cfg(windows)]
pub mod runtime_files;
