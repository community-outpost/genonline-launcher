//! The Visual C++ runtime as the registry records its installation.

use crate::platform::{
    client_runtime::ClientRuntime,
    vcruntime::{self, RuntimeStatus, RuntimeVersion},
};

pub struct VcRegistryClientRuntime;

impl ClientRuntime for VcRegistryClientRuntime {
    fn status(&self, minimum: RuntimeVersion) -> Option<RuntimeStatus> {
        Some(vcruntime::detect(&vcruntime::SystemRegistry, minimum))
    }
}
