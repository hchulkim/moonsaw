//! Collects everything a conversion dropped or simplified.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Default)]
pub struct Report(BTreeMap<&'static str, usize>);

impl Report {
    pub fn lost(&mut self, what: &'static str) {
        *self.0.entry(what).or_default() += 1;
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn count(&self, what: &str) -> usize {
        self.0.get(what).copied().unwrap_or(0)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (what, n) in &self.0 {
            writeln!(f, "warning: {what} (x{n})")?;
        }
        Ok(())
    }
}
