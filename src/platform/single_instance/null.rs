//! No single-instance check: every start is the first.

use super::{Held, Instances, Owner};
use std::{io, time::Duration};

pub struct NullInstances;

struct NullClaim;

impl Held for NullClaim {}

impl Instances for NullInstances {
    type Guard = Box<dyn Held>;

    fn try_claim(&self, _wait: Duration) -> io::Result<Option<Box<dyn Held>>> {
        Ok(Some(Box::new(NullClaim)))
    }

    fn holder(&self) -> Option<Owner> {
        None
    }

    fn activate(&self, _owner: Owner) -> bool {
        false
    }
}
