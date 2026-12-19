//! The names a converted document must always present as arrays (`ArrayPaths.java`): a bare name
//! forces that element wherever it appears, a dotted path forces it at one place from the root.

use std::collections::BTreeSet;

pub const MAX_LENGTH: usize = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArrayPaths {
    names: BTreeSet<String>,
    paths: BTreeSet<String>,
}

impl ArrayPaths {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn parse(declaration: Option<&str>) -> Self {
        let mut result = Self::default();
        for entry in declaration.unwrap_or("").split(',') {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains('.') {
                result.paths.insert(trimmed.to_string());
            } else {
                result.names.insert(trimmed.to_string());
            }
        }
        result
    }

    pub fn forces_array(&self, path: &str) -> bool {
        if self.is_empty() {
            return false;
        }
        if self.paths.contains(path) {
            return true;
        }
        self.names.contains(path.rsplit('.').next().unwrap_or(path))
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.paths.is_empty()
    }
}
