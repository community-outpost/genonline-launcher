//! The client runs on what the system already has.

use super::ClientRuntime;
use crate::platform::vcruntime::{RuntimeReading, RuntimeVersion};
use std::path::Path;

pub struct NullClientRuntime;

impl ClientRuntime for NullClientRuntime {
    fn reading(
        &self,
        _minimum: RuntimeVersion,
        _game_dir: Option<&Path>,
    ) -> Option<RuntimeReading> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_a_runtime_has_nothing_to_check() {
        assert_eq!(
            NullClientRuntime.reading(RuntimeVersion::new(14, 44, 35211), None),
            None
        );
    }
}
