//! Package index of [CRAN](https://cran.r-project.org/).

use crate::{http::load_text, ProviderError};
use deb822_fast::{Deb822, Paragraph};
use std::collections::BTreeSet;

/// Index with the control data of all packages.
const INDEX_URL: &str = "https://cran.r-project.org/src/contrib/PACKAGES";

/// Fields with the packages that are necessary to install a package.
const DEPENDENCY_FIELDS: [&str; 3] = ["Depends", "Imports", "LinkingTo"];

/// A package in the index of CRAN
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CranPackage {
    /// Package name, e.g. "ggplot2"
    pub name: String,
    /// Latest version
    pub version: String,
    /// Whether the license is known to be free, or known not to be
    pub license_is_foss: Option<bool>,
    /// Whether the license is known to restrict who can use the package
    pub license_restricts_use: Option<bool>,
    /// The only type of operating system that this works on, "unix" or "windows"
    pub os_type: Option<String>,
    /// Packages that this depends on, imports or links to
    ///
    /// This includes those that come with R, but not R itself.
    pub dependencies: BTreeSet<String>,
}

fn parse_bool(value: &str) -> Result<bool, ProviderError> {
    match value {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => Err(ProviderError::ParseError(format!(
            "Expected yes or no in CRAN index: {:?}",
            value
        ))),
    }
}

impl TryFrom<&Paragraph> for CranPackage {
    type Error = ProviderError;

    fn try_from(paragraph: &Paragraph) -> Result<Self, Self::Error> {
        let field = |name: &str| paragraph.get(name).map(str::trim);
        let required = |name: &str| {
            field(name)
                .map(str::to_string)
                .ok_or_else(|| ProviderError::ParseError(format!("CRAN package without {}", name)))
        };
        Ok(Self {
            name: required("Package")?,
            version: required("Version")?,
            license_is_foss: field("License_is_FOSS").map(parse_bool).transpose()?,
            license_restricts_use: field("License_restricts_use").map(parse_bool).transpose()?,
            os_type: field("OS_type").map(str::to_string),
            dependencies: DEPENDENCY_FIELDS
                .iter()
                .filter_map(|name| paragraph.get(name))
                .flat_map(|dependencies| dependencies.split(','))
                // They can have a version, e.g. "rlang (>= 1.1.0)"
                .filter_map(|dependency| dependency.split('(').next())
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty() && name != "R")
                .collect(),
        })
    }
}

/// Parse a CRAN package index, also known as a PACKAGES file
///
/// This leaves out the packages that are only for another version of R.
pub fn parse_cran_index(index: &str) -> Result<Vec<CranPackage>, ProviderError> {
    let index: Deb822 = index
        .parse()
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse CRAN index: {}", e)))?;
    index
        .iter()
        .filter(|paragraph| paragraph.get("Path").is_none())
        .map(CranPackage::try_from)
        .collect()
}

/// Load the index of the packages on CRAN
pub async fn load_cran_index() -> Result<Vec<CranPackage>, ProviderError> {
    parse_cran_index(&load_text(INDEX_URL).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_index() {
        assert_eq!(
            parse_cran_index(
                "Package: Foo\nVersion: 1.2-3\nDepends: R (>= 4.1), methods\n\
                 Imports: rlang (>= 1.1.0),\n        bar\nLinkingTo: bar\nLicense: GPL-3\n\n\
                 Package: Foo\nVersion: 1.3-1\nPath: 4.7.0/Recommended\n\n\
                 Package: win\nVersion: 1.0\nLicense_is_FOSS: no\n\
                 License_restricts_use: yes\nOS_type: windows\n",
            )
            .unwrap(),
            vec![
                CranPackage {
                    name: "Foo".to_string(),
                    version: "1.2-3".to_string(),
                    license_is_foss: None,
                    license_restricts_use: None,
                    os_type: None,
                    dependencies: ["bar", "methods", "rlang"].map(String::from).into(),
                },
                CranPackage {
                    name: "win".to_string(),
                    version: "1.0".to_string(),
                    license_is_foss: Some(false),
                    license_restricts_use: Some(true),
                    os_type: Some("windows".to_string()),
                    dependencies: BTreeSet::new(),
                },
            ]
        );
    }

    #[test]
    fn test_parse_invalid_index() {
        assert!(parse_cran_index("Package: foo\n").is_err());
        assert!(parse_cran_index("Version: 1.0\n").is_err());
        assert!(parse_cran_index("Package: foo\nVersion: 1.0\nLicense_is_FOSS: maybe\n").is_err());
    }
}
