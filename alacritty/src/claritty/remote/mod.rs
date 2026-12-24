//! Files on other machines: looking at them, and editing them here.

pub mod agent;
pub mod transport;

#[cfg(all(test, unix))]
mod tests;
