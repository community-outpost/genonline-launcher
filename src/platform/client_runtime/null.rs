//! The client runs on what the system already has.

use super::ClientRuntime;
use crate::platform::vcruntime::{RuntimeStatus, RuntimeVersion};

pub struct NullClientRuntime;

impl ClientRuntime for NullClientRuntime {
    fn status(&self, _minimum: RuntimeVersion) -> Option<RuntimeStatus> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_a_runtime_has_nothing_to_check() {
        assert_eq!(
            NullClientRuntime.status(RuntimeVersion::new(14, 44, 35211)),
            None
        );
    }
}
