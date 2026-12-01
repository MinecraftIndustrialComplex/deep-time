// SPDX-License-Identifier: MPL-2.0
//! Strict flag parsing for the v3 subcommands: unknown, duplicate or value-less flags are
//! errors, never ignored (a typo must not silently change what runs).

use super::CliError;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

pub struct Args {
    values: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}

impl Args {
    /// `value_flags` take the next token as their value (even if it starts with `-`, so
    /// `--bx -5` works); `bool_flags` take none.
    pub fn parse(
        raw: &[String],
        value_flags: &[&str],
        bool_flags: &[&str],
    ) -> Result<Self, CliError> {
        let mut values = BTreeMap::new();
        let mut flags = BTreeSet::new();
        let mut it = raw.iter();
        while let Some(token) = it.next() {
            if value_flags.contains(&token.as_str()) {
                let value = it
                    .next()
                    .ok_or_else(|| CliError::new(format!("flag {token} needs a value")))?;
                if values.insert(token.clone(), value.clone()).is_some() {
                    return Err(CliError::new(format!("flag {token} given twice")));
                }
            } else if bool_flags.contains(&token.as_str()) {
                if !flags.insert(token.clone()) {
                    return Err(CliError::new(format!("flag {token} given twice")));
                }
            } else {
                let mut known: Vec<&str> = value_flags.iter().chain(bool_flags).copied().collect();
                known.sort_unstable();
                return Err(CliError::new(format!(
                    "unknown argument '{token}' (expected one of: {})",
                    known.join(", ")
                )));
            }
        }
        Ok(Self { values, flags })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn require(&self, name: &str) -> Result<&str, CliError> {
        self.get(name)
            .ok_or_else(|| CliError::new(format!("missing required flag {name}")))
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    pub fn parse_opt<T: FromStr>(&self, name: &str) -> Result<Option<T>, CliError> {
        self.get(name)
            .map(|v| {
                v.parse::<T>()
                    .map_err(|_| CliError::new(format!("flag {name} has invalid value '{v}'")))
            })
            .transpose()
    }

    pub fn parse_req<T: FromStr>(&self, name: &str) -> Result<T, CliError> {
        self.parse_opt(name)?
            .ok_or_else(|| CliError::new(format!("missing required flag {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_values_flags_and_negative_numbers() {
        let a = Args::parse(
            &v(&["--bx", "-5", "--resume", "--store", "/x"]),
            &["--bx", "--store"],
            &["--resume"],
        )
        .unwrap();
        assert_eq!(a.parse_req::<i64>("--bx").unwrap(), -5);
        assert!(a.flag("--resume"));
        assert_eq!(a.require("--store").unwrap(), "/x");
        assert!(a.get("--missing").is_none());
    }

    #[test]
    fn rejects_unknown_duplicate_and_valueless_flags() {
        assert!(Args::parse(&v(&["--nope"]), &["--a"], &[]).is_err());
        assert!(Args::parse(&v(&["--a", "1", "--a", "2"]), &["--a"], &[]).is_err());
        assert!(Args::parse(&v(&["--a"]), &["--a"], &[]).is_err());
        assert!(Args::parse(&v(&["--r", "--r"]), &[], &["--r"]).is_err());
        let a = Args::parse(&v(&["--a", "x"]), &["--a"], &[]).unwrap();
        assert!(a.parse_req::<u64>("--a").is_err());
    }
}
