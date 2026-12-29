//! See <https://docs.octave.org/latest/The-DESCRIPTION-File.html>

use crate::{
    vcs, Certainty, GuesserSettings, Person, ProviderError, UpstreamDatum,
    UpstreamDatumWithMetadata,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Read the fields in a DESCRIPTION file, with the names in lowercase.
fn parse_fields(contents: &str) -> Result<Vec<(String, String)>, ProviderError> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in contents.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            let (_, value) = fields.last_mut().ok_or_else(|| {
                ProviderError::ParseError(format!("continuation without a field: {line}"))
            })?;
            value.push('\n');
            value.push_str(line.trim());
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| ProviderError::ParseError(format!("line without a field: {line}")))?;
        fields.push((name.trim().to_lowercase(), value.trim().to_string()));
    }
    Ok(fields)
}

/// Whether a DESCRIPTION file is for an Octave package, rather than one for R.
///
/// R has the name of the package in the Package field.
pub fn is_octave_description(contents: &str) -> bool {
    parse_fields(contents).is_ok_and(|fields| {
        let has_field = |field: &str| fields.iter().any(|(name, _)| name == field);
        has_field("name") && !has_field("package")
    })
}

/// Parse upstream metadata from an Octave package DESCRIPTION file
pub async fn guess_from_octave_description(
    path: &std::path::Path,
    _settings: &GuesserSettings,
) -> Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let contents = std::fs::read_to_string(path)?;
    let mut results = Vec::new();
    let mut add = |datum, certainty| {
        results.push(UpstreamDatumWithMetadata {
            datum,
            certainty: Some(certainty),
            origin: Some(path.into()),
        })
    };
    for (name, value) in parse_fields(&contents)? {
        match name.as_str() {
            "name" => add(UpstreamDatum::Name(value), Certainty::Certain),
            "version" => add(UpstreamDatum::Version(value), Certainty::Certain),
            "title" => add(
                UpstreamDatum::Summary(value.replace('\n', " ")),
                Certainty::Certain,
            ),
            "description" => add(UpstreamDatum::Description(value), Certainty::Certain),
            "license" => add(UpstreamDatum::License(value), Certainty::Certain),
            // There can be several, separated by commas.
            "maintainer" if !value.contains(',') => add(
                UpstreamDatum::Maintainer(Person::from(value.as_str())),
                Certainty::Certain,
            ),
            "url" => {
                if let Ok(url) = value.parse::<url::Url>() {
                    if let Some(repository) = vcs::guess_repo_from_url(&url, None).await {
                        add(UpstreamDatum::Repository(repository), Certainty::Confident);
                    }
                    add(UpstreamDatum::Homepage(value), Certainty::Possible);
                } else {
                    log::warn!("Invalid URL in {}: {}", path.display(), value);
                }
            }
            _ => {}
        }
    }
    Ok(results)
}

/// Index of [Octave packages](https://packages.octave.org/).
const INDEX_URL: &str = "https://gnu-octave.github.io/packages/packages.json";

/// A package in the index of Octave packages
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OctavePackage {
    /// Links to e.g. the repository
    #[serde(default)]
    pub links: Vec<OctaveLink>,
    /// Releases, starting with the newest
    pub versions: Vec<OctaveRelease>,
}

/// A link of a package in the index of Octave packages
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OctaveLink {
    /// What this links to, e.g. "repository"
    pub label: String,
    /// The URL, if there is one
    pub url: Option<String>,
}

/// A release in the index of Octave packages
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OctaveRelease {
    /// Version, or e.g. "dev" for the development version
    pub id: String,
    /// Dependencies, with their versions, e.g. "octave (>= 7.0.0)"
    #[serde(default)]
    pub depends: Vec<String>,
}

impl OctaveRelease {
    /// Names of the dependencies
    ///
    /// This includes Octave itself.
    pub fn dependencies(&self) -> BTreeSet<&str> {
        self.depends
            .iter()
            .filter_map(|dependency| dependency.split([' ', '(']).next())
            .filter(|name| !name.is_empty())
            .collect()
    }
}

impl OctavePackage {
    /// The latest release that isn't a development version
    pub fn latest_release(&self) -> Option<&OctaveRelease> {
        let is_stable = |id: &str| id.chars().all(|c| c.is_ascii_digit() || c == '.');
        self.versions.iter().find(|release| is_stable(&release.id))
    }

    /// URL of the repository
    pub fn repository(&self) -> Option<&str> {
        let link = self.links.iter().find(|link| link.label == "repository")?;
        link.url.as_deref()
    }
}

/// Load the index of Octave packages, by name
pub async fn load_octave_index() -> Result<BTreeMap<String, OctavePackage>, ProviderError> {
    let url = INDEX_URL.parse().unwrap();
    let index = crate::load_json_url(&url, None).await?;
    serde_json::from_value(index)
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse Octave index: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTION: &str = "# A comment\n\
        name: tablicious\n\
        Version: 0.4.8-SNAPSHOT\n\
        Title: Tabular data for GNU Octave\n\
        Description: Table class for storing tabular\n  data.\n\
        Maintainer: Joe Example <joe@example.com>\n\
        Categories: statistics\n\
        Url: https://example.com/tablicious\n";

    #[test]
    fn test_is_octave_description() {
        assert!(is_octave_description(DESCRIPTION));
        assert!(!is_octave_description("Package: foo\nVersion: 1.0\n"));
        assert!(!is_octave_description("Just some text\n"));
    }

    #[tokio::test]
    async fn test_guess() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("DESCRIPTION");
        std::fs::write(&path, DESCRIPTION).unwrap();
        let data = guess_from_octave_description(&path, &GuesserSettings::default())
            .await
            .unwrap();
        assert_eq!(
            vec![
                UpstreamDatum::Name("tablicious".to_string()),
                UpstreamDatum::Version("0.4.8-SNAPSHOT".to_string()),
                UpstreamDatum::Summary("Tabular data for GNU Octave".to_string()),
                UpstreamDatum::Description("Table class for storing tabular\ndata.".to_string()),
                UpstreamDatum::Maintainer(Person::from("Joe Example <joe@example.com>")),
                UpstreamDatum::Homepage("https://example.com/tablicious".to_string()),
            ],
            data.into_iter().map(|d| d.datum).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_index() {
        let index: BTreeMap<String, OctavePackage> = serde_json::from_value(serde_json::json!({
            "foo": {
                "description": "Foo",
                "links": [
                    {"icon": "far fa-copyright", "label": "GPL-3.0-or-later", "url": null},
                    {"icon": "fas fa-code-branch", "label": "repository",
                     "url": "https://github.com/example/foo"},
                ],
                "versions": [
                    {"id": "dev", "depends": []},
                    {"id": "1.2.0", "depends": ["octave (>= 7.0.0)", "pkg", "io(>=2)"]},
                    {"id": "1.1.0"},
                ],
            },
        }))
        .unwrap();
        let foo = &index["foo"];
        assert_eq!(foo.repository(), Some("https://github.com/example/foo"));
        let release = foo.latest_release().unwrap();
        assert_eq!(release.id, "1.2.0");
        assert_eq!(
            release.dependencies(),
            BTreeSet::from(["io", "octave", "pkg"])
        );
    }
}
