//! Package index of the current release of [Bioconductor](https://bioconductor.org/).

use crate::{HTTPJSONError, ProviderError};
use deb822_fast::{Deb822, Paragraph};
use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

/// Index with the control data of all software packages.
const INDEX_URL: &str = "https://bioconductor.org/packages/release/bioc/VIEWS";

/// Average number of distinct IP addresses that download each package monthly.
const DOWNLOAD_SCORES_URL: &str =
    "https://bioconductor.org/packages/stats/bioc/bioc_pkg_scores.tab";

/// The index is several megabytes.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Fields with the names of packages that need a package.
const REVERSE_DEPENDENCY_FIELDS: [&str; 3] = ["dependsOnMe", "importsMe", "linksToMe"];

/// A package in the index of Bioconductor
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BioconductorPackage {
    /// Package name, e.g. "GenomicRanges"
    pub name: String,
    /// Version in this release of Bioconductor
    pub version: Option<String>,
    /// URL of the git repository
    pub git_url: Option<String>,
    /// Branch that the package was built from, e.g. "RELEASE_3_24"
    pub git_branch: Option<String>,
    /// Packages that depend on, import or link to this one
    pub reverse_dependencies: BTreeSet<String>,
}

impl BioconductorPackage {
    /// Branch URL in the form that Breezy uses, if this was built from a release
    /// branch.
    pub fn release_branch_url(&self) -> Option<String> {
        let url = self.git_url.as_ref()?;
        let branch = self.git_branch.as_ref()?;
        branch
            .starts_with("RELEASE_")
            .then(|| format!("{url},branch={branch}"))
    }
}

impl TryFrom<&Paragraph> for BioconductorPackage {
    type Error = ProviderError;

    fn try_from(paragraph: &Paragraph) -> Result<Self, Self::Error> {
        let field = |name: &str| paragraph.get(name).map(|value| value.trim().to_string());
        Ok(Self {
            name: field("Package").ok_or_else(|| {
                ProviderError::ParseError("Bioconductor package without a name".to_string())
            })?,
            version: field("Version"),
            git_url: field("git_url"),
            git_branch: field("git_branch"),
            reverse_dependencies: REVERSE_DEPENDENCY_FIELDS
                .iter()
                .filter_map(|name| paragraph.get(name))
                .flat_map(|names| names.split(','))
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect(),
        })
    }
}

/// Parse a Bioconductor package index, also known as a VIEWS file
pub fn parse_bioconductor_index(index: &str) -> Result<Vec<BioconductorPackage>, ProviderError> {
    let index: Deb822 = index.parse().map_err(|e| {
        ProviderError::ParseError(format!("Failed to parse Bioconductor index: {}", e))
    })?;
    index.iter().map(BioconductorPackage::try_from).collect()
}

/// Parse the table with the download score of each package
///
/// This can include packages that are no longer in Bioconductor.
pub fn parse_bioconductor_download_scores(
    scores: &str,
) -> Result<HashMap<String, u64>, ProviderError> {
    // The first line has the names of the columns.
    scores
        .lines()
        .skip(1)
        .map(|line| {
            line.split_once('\t')
                .and_then(|(name, score)| Some((name.to_string(), score.trim().parse().ok()?)))
                .ok_or_else(|| {
                    ProviderError::ParseError(format!("Invalid Bioconductor score: {:?}", line))
                })
        })
        .collect()
}

async fn load_text(url: &str) -> Result<String, HTTPJSONError> {
    let client = crate::http::build_client()
        .timeout(TIMEOUT)
        .build()
        .map_err(HTTPJSONError::HTTPError)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(HTTPJSONError::HTTPError)?;
    if !response.status().is_success() {
        return Err(HTTPJSONError::Error {
            url: response.url().clone(),
            status: response.status().as_u16(),
            response: Box::new(response),
        });
    }
    response.text().await.map_err(HTTPJSONError::HTTPError)
}

/// Load the index of the software packages in the current release of Bioconductor
pub async fn load_bioconductor_index() -> Result<Vec<BioconductorPackage>, ProviderError> {
    parse_bioconductor_index(&load_text(INDEX_URL).await?)
}

/// Load the download score of each Bioconductor package
pub async fn load_bioconductor_download_scores() -> Result<HashMap<String, u64>, ProviderError> {
    parse_bioconductor_download_scores(&load_text(DOWNLOAD_SCORES_URL).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_index() {
        let packages = parse_bioconductor_index(
            "Package: Foo\nVersion: 1.2.0\n\
             git_url: https://git.bioconductor.org/packages/Foo\n\
             git_branch: RELEASE_3_24\n\
             dependsOnMe: a, b,\n        c\nimportsMe: d\nlinksToMe: d\n\n\
             Package: Bar\nVersion: 1.3.1\n\
             git_url: https://git.bioconductor.org/packages/Bar\ngit_branch: devel\n",
        )
        .unwrap();
        assert_eq!(
            packages,
            vec![
                BioconductorPackage {
                    name: "Foo".to_string(),
                    version: Some("1.2.0".to_string()),
                    git_url: Some("https://git.bioconductor.org/packages/Foo".to_string()),
                    git_branch: Some("RELEASE_3_24".to_string()),
                    reverse_dependencies: ["a", "b", "c", "d"].map(String::from).into(),
                },
                BioconductorPackage {
                    name: "Bar".to_string(),
                    version: Some("1.3.1".to_string()),
                    git_url: Some("https://git.bioconductor.org/packages/Bar".to_string()),
                    git_branch: Some("devel".to_string()),
                    reverse_dependencies: BTreeSet::new(),
                },
            ]
        );
        assert_eq!(
            packages[0].release_branch_url().as_deref(),
            Some("https://git.bioconductor.org/packages/Foo,branch=RELEASE_3_24")
        );
        assert_eq!(packages[1].release_branch_url(), None);
    }

    #[test]
    fn test_parse_index_without_name() {
        assert!(parse_bioconductor_index("Version: 1.0\n").is_err());
    }

    #[test]
    fn test_parse_download_scores() {
        assert_eq!(
            parse_bioconductor_download_scores("Package\tDownload_score\nFoo\t20\nBar\t10\n")
                .unwrap(),
            HashMap::from([("Foo".to_string(), 20), ("Bar".to_string(), 10)])
        );
        assert!(parse_bioconductor_download_scores("Package\tDownload_score\nfoo\n").is_err());
        assert!(parse_bioconductor_download_scores("Package\tDownload_score\nfoo\tbar\n").is_err());
    }
}
