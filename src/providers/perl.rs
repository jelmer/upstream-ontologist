use crate::{
    Certainty, GuesserSettings, Origin, ProviderError, UpstreamDatum, UpstreamDatumWithMetadata,
    UpstreamMetadata,
};
use lazy_regex::regex;
use serde::Deserialize;

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Extracts upstream metadata from Perl POD documentation
pub fn guess_from_pod(
    contents: &str,
    origin: &Origin,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let mut by_header: HashMap<String, String> = HashMap::new();
    let mut inheader: Option<String> = None;

    for line in contents.lines() {
        if line.starts_with("=head1 ") {
            inheader = Some(line.trim_start_matches("=head1 ").to_string());
            by_header.insert(inheader.clone().unwrap().to_uppercase(), String::new());
        } else if let Some(header) = &inheader {
            if let Some(value) = by_header.get_mut(&header.to_uppercase()) {
                value.push_str(line)
            }
        }
    }

    let mut upstream_data: Vec<UpstreamDatumWithMetadata> = Vec::new();

    if let Some(description) = by_header.get("DESCRIPTION") {
        let mut description = description.trim_start_matches('\n').to_string();
        description = regex!(r"[FXZSCBI]\\<([^>]+)>")
            .replace_all(&description, "$1")
            .into_owned();
        description = regex!(r"L\\<([^\|]+)\|([^\\>]+)\\>")
            .replace_all(&description, "$2")
            .into_owned();
        description = regex!(r"L\\<([^\\>]+)\\>")
            .replace_all(&description, "$1")
            .into_owned();

        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Description(description),
            certainty: Some(Certainty::Certain),
            origin: Some(origin.clone()),
        });
    }

    if let Some(name) = by_header.get("NAME") {
        let lines: Vec<&str> = name.trim().lines().collect();
        if let Some(line) = lines.first() {
            if let Some((name, summary)) = line.split_once(" - ") {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Name(name.trim().to_string()),
                    certainty: Some(Certainty::Confident),
                    origin: Some(origin.clone()),
                });
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Summary(summary.trim().to_string()),
                    certainty: Some(Certainty::Confident),
                    origin: Some(origin.clone()),
                });
            } else if !line.contains(' ') {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Name(line.trim().to_string()),
                    certainty: Some(Certainty::Confident),
                    origin: Some(origin.clone()),
                });
            }
        }
    }

    Ok(upstream_data)
}

/// Extracts upstream metadata from a Perl module file
pub fn guess_from_perl_module(
    path: &Path,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    match Command::new("perldoc").arg("-u").arg(path).output() {
        Ok(output) => guess_from_pod(
            &String::from_utf8_lossy(&output.stdout),
            &Origin::Path(path.into()),
        ),
        Err(e) => Err(ProviderError::Other(format!(
            "Error running perldoc: {}",
            e
        ))),
    }
}

/// Guesses upstream metadata based on Perl distribution name
pub fn guess_from_perl_dist_name(
    path: &Path,
    dist_name: &str,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let mod_path = PathBuf::from(format!(
        "{}/lib/{}.pm",
        std::path::Path::new(path)
            .parent()
            .expect("parent")
            .display(),
        dist_name.replace('-', "/")
    ));

    if mod_path.exists() {
        guess_from_perl_module(mod_path.as_path())
    } else {
        Ok(Vec::new())
    }
}

#[cfg(feature = "dist-ini")]
/// Extracts upstream metadata from Dist::Zilla dist.ini file
pub fn guess_from_dist_ini(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let parser = ini::Ini::load_from_file(path)
        .map_err(|e| ProviderError::ParseError(format!("Error parsing dist.ini: {}", e)))?;

    let dist_name = parser
        .get_from::<&str>(None, "name")
        .map(|name| UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(name.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });

    let version =
        parser
            .get_from::<&str>(None, "version")
            .map(|version| UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Version(version.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });

    let summary =
        parser
            .get_from::<&str>(None, "abstract")
            .map(|summary| UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Summary(summary.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });

    let bug_database = parser
        .get_from(Some("MetaResources"), "bugtracker.web")
        .map(|bugtracker| UpstreamDatumWithMetadata {
            datum: UpstreamDatum::BugDatabase(bugtracker.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });

    let repository = parser
        .get_from(Some("MetaResources"), "repository.url")
        .map(|repository| UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Repository(repository.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });

    let license =
        parser
            .get_from::<&str>(None, "license")
            .map(|license| UpstreamDatumWithMetadata {
                datum: UpstreamDatum::License(license.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });

    let copyright = match (
        parser.get_from::<&str>(None, "copyright_year"),
        parser.get_from::<&str>(None, "copyright_holder"),
    ) {
        (Some(year), Some(holder)) => Some(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Copyright(format!("{} {}", year, holder)),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        }),
        _ => None,
    };

    let mut upstream_data: Vec<UpstreamDatumWithMetadata> = Vec::new();

    if let Some(dist_name) = dist_name {
        upstream_data.push(dist_name);
    }
    if let Some(version) = version {
        upstream_data.push(version);
    }
    if let Some(summary) = summary {
        upstream_data.push(summary);
    }
    if let Some(bug_database) = bug_database {
        upstream_data.push(bug_database);
    }
    if let Some(repository) = repository {
        upstream_data.push(repository);
    }
    if let Some(license) = license {
        upstream_data.push(license);
    }
    if let Some(copyright) = copyright {
        upstream_data.push(copyright);
    }

    if let Some(dist_name) = parser.get_from::<&str>(None, "name") {
        upstream_data.extend(guess_from_perl_dist_name(path, dist_name)?);
    }

    Ok(upstream_data)
}

/// Extracts upstream metadata from Perl META.json file
pub fn guess_from_meta_json(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let mut file = File::open(path)?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;

    let data: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&contents)
        .map_err(|e| ProviderError::ParseError(format!("Error parsing META.json: {}", e)))?;

    let mut upstream_data: Vec<UpstreamDatumWithMetadata> = Vec::new();

    if let Some(name) = data.get("name").and_then(serde_json::Value::as_str) {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(name.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(version) = data.get("version").and_then(serde_json::Value::as_str) {
        let version = version.strip_prefix('v').unwrap_or(version);
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Version(version.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(summary) = data.get("abstract").and_then(serde_json::Value::as_str) {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Summary(summary.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(resources) = data.get("resources").and_then(serde_json::Value::as_object) {
        if let Some(bugtracker) = resources
            .get("bugtracker")
            .and_then(serde_json::Value::as_object)
        {
            if let Some(web) = bugtracker.get("web").and_then(serde_json::Value::as_str) {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::BugDatabase(web.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
                // TODO: Support resources["bugtracker"]["mailto"]
            }
        }

        if let Some(homepage) = resources
            .get("homepage")
            .and_then(serde_json::Value::as_str)
        {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Homepage(homepage.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(repo) = resources
            .get("repository")
            .and_then(serde_json::Value::as_object)
        {
            if let Some(url) = repo.get("url").and_then(serde_json::Value::as_str) {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Repository(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(web) = repo.get("web").and_then(serde_json::Value::as_str) {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::RepositoryBrowse(web.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }
        }
    }

    // Wild guess:
    if let Some(dist_name) = data.get("name").and_then(serde_json::Value::as_str) {
        upstream_data.extend(guess_from_perl_dist_name(path, dist_name)?);
    }

    Ok(upstream_data)
}

/// Guess upstream metadata from a META.yml file.
///
/// See <http://module-build.sourceforge.net/META-spec-v1.4.html> for the
/// specification of the format.
pub fn guess_from_meta_yml(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let mut file = File::open(path)?;

    let mut contents = String::new();
    file.read_to_string(&mut contents)?;

    let data: serde_norway::Value = serde_norway::from_str(&contents)
        .map_err(|e| ProviderError::ParseError(format!("Error parsing META.yml: {}", e)))?;

    let mut upstream_data = Vec::new();

    if let Some(name) = data.get("name") {
        if let Some(name) = name.as_str() {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Name(name.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }
    }

    if let Some(license) = data.get("license") {
        if let Some(license) = license.as_str() {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::License(license.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }
    }

    if let Some(version) = data.get("version") {
        if let Some(version) = version.as_str() {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Version(version.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }
    }

    if let Some(resources) = data.get("resources") {
        if let Some(bugtracker) = resources.get("bugtracker").and_then(|v| v.as_str()) {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::BugDatabase(bugtracker.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(homepage) = resources.get("homepage").and_then(|v| v.as_str()) {
            upstream_data.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Homepage(homepage.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(repository) = resources.get("repository") {
            if let Some(url) = repository.get("url").and_then(|v| v.as_str()) {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Repository(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            } else if let Some(url) = repository.as_str() {
                upstream_data.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Repository(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            } else {
                log::warn!(
                    "META.yml: unexpected type for 'repository': {:?}",
                    repository
                );
            }
        }
    }

    // Wild guess:
    if let Some(dist_name) = data.get("name") {
        if let Some(dist_name) = dist_name.as_str() {
            upstream_data.extend(guess_from_perl_dist_name(path, dist_name)?);
        }
    }

    Ok(upstream_data)
}

/// Extracts upstream metadata from Makefile.PL
pub fn guess_from_makefile_pl(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let mut dist_name = None;
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut results = Vec::new();
    let name_regex = regex!("name '([^'\"]+)';$");
    let repository_regex = regex!("repository '([^'\"]+)';$");

    for line in reader.lines().map_while(Result::ok) {
        if let Some(captures) = name_regex.captures(&line) {
            dist_name = Some(captures.get(1).unwrap().as_str().to_owned());
            let name = dist_name.as_ref().unwrap().to_owned();
            results.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Name(name),
                certainty: Some(Certainty::Confident),
                origin: Some(path.into()),
            });
        }
        if let Some(captures) = repository_regex.captures(&line) {
            let repository = captures.get(1).unwrap().as_str().to_owned();
            results.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Repository(repository),
                certainty: Some(Certainty::Confident),
                origin: Some(path.into()),
            });
        }
    }

    if let Some(dist_name) = dist_name {
        results.extend(guess_from_perl_dist_name(path, &dist_name)?);
    }

    Ok(results)
}

/// Links for a CPAN distribution
#[derive(Debug, Default, Deserialize)]
pub struct CpanResources {
    /// Home page
    pub homepage: Option<String>,
    /// Version control repository
    pub repository: Option<CpanRepository>,
    /// Bug tracker
    pub bugtracker: Option<CpanBugtracker>,
}

/// Repository of a CPAN distribution
#[derive(Debug, Deserialize)]
pub struct CpanRepository {
    /// URL to clone
    pub url: Option<String>,
    /// URL to browse
    pub web: Option<String>,
}

/// Bug tracker of a CPAN distribution
#[derive(Debug, Deserialize)]
pub struct CpanBugtracker {
    /// URL of the bug tracker
    pub web: Option<String>,
    /// Email address to report bugs to
    pub mailto: Option<String>,
}

/// Release of a CPAN distribution
#[derive(Debug, Deserialize)]
pub struct CpanRelease {
    /// Distribution name, e.g. "Foo-Bar"
    pub distribution: String,
    /// Name of the release, e.g. "Foo-Bar-1.0"
    pub name: String,
    /// Name of the main module, e.g. "Foo::Bar"
    pub main_module: Option<String>,
    /// Short description
    pub r#abstract: Option<String>,
    /// URL of the tarball
    pub download_url: url::Url,
    /// Links
    #[serde(default)]
    pub resources: CpanResources,
}

impl CpanRelease {
    /// Version of the release
    ///
    /// The API also has a field for this, but that is a number for some releases,
    /// which loses any trailing zeros.
    pub fn version(&self) -> Option<&str> {
        self.name
            .strip_prefix(&self.distribution)?
            .strip_prefix('-')
            .filter(|version| !version.is_empty())
    }
}

impl From<CpanRelease> for UpstreamMetadata {
    fn from(release: CpanRelease) -> Self {
        let version = release.version().map(str::to_string);
        let resources = release.resources;
        let (repository, repository_browse) = resources
            .repository
            .map_or((None, None), |repository| (repository.url, repository.web));
        let (bug_database, bug_submit) = resources
            .bugtracker
            .map_or((None, None), |tracker| (tracker.web, tracker.mailto));
        let data = [
            Some(UpstreamDatum::Name(release.distribution)),
            version.map(UpstreamDatum::Version),
            Some(UpstreamDatum::Archive("CPAN".to_string())),
            Some(UpstreamDatum::Download(release.download_url.to_string())),
            release.r#abstract.map(UpstreamDatum::Summary),
            resources.homepage.map(UpstreamDatum::Homepage),
            repository
                .or_else(|| repository_browse.clone())
                .map(UpstreamDatum::Repository),
            repository_browse.map(UpstreamDatum::RepositoryBrowse),
            bug_database.map(UpstreamDatum::BugDatabase),
            bug_submit.map(|email| UpstreamDatum::BugSubmit(format!("mailto:{email}"))),
        ];

        let mut metadata = UpstreamMetadata::default();
        for datum in data.into_iter().flatten() {
            metadata.insert(UpstreamDatumWithMetadata {
                datum,
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }
        metadata
    }
}

/// Loads the latest release of a CPAN distribution from the MetaCPAN API
pub async fn load_cpan_data(distribution: &str) -> Result<CpanRelease, ProviderError> {
    let url: url::Url = format!("https://fastapi.metacpan.org/v1/release/{distribution}")
        .parse()
        .map_err(|e: url::ParseError| ProviderError::Other(e.to_string()))?;

    let data = crate::load_json_url(&url, None).await?;

    serde_json::from_value(data)
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse CPAN data: {}", e)))
}

/// Retrieves upstream metadata for a CPAN distribution, e.g. "Foo-Bar"
pub async fn remote_cpan_data(distribution: &str) -> Result<UpstreamMetadata, ProviderError> {
    Ok(load_cpan_data(distribution).await?.into())
}

/// How many other distributions are downstream of a CPAN distribution
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CpanRiver {
    /// Distributions that depend on it directly
    pub immediate: u64,
    /// Distributions that depend on it, directly or indirectly
    pub total: u64,
}

/// A CPAN distribution
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CpanDistribution {
    /// Distribution name, e.g. "Foo-Bar"
    pub name: String,
    /// What is downstream, if known
    pub river: Option<CpanRiver>,
}

fn parse_cpan_search(data: serde_json::Value) -> Result<Vec<CpanDistribution>, ProviderError> {
    #[derive(serde::Deserialize)]
    struct SearchResult {
        hits: Hits,
    }

    #[derive(serde::Deserialize)]
    struct Hits {
        hits: Vec<Hit>,
    }

    #[derive(serde::Deserialize)]
    struct Hit {
        #[serde(rename = "_source")]
        distribution: CpanDistribution,
    }

    let result: SearchResult = serde_json::from_value(data)
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse CPAN data: {}", e)))?;
    Ok(result
        .hits
        .hits
        .into_iter()
        .map(|hit| hit.distribution)
        .collect())
}

/// Loads information about a CPAN distribution from the MetaCPAN API
pub async fn load_cpan_distribution(distribution: &str) -> Result<CpanDistribution, ProviderError> {
    let url: url::Url = format!("https://fastapi.metacpan.org/v1/distribution/{distribution}")
        .parse()
        .map_err(|e: url::ParseError| ProviderError::Other(e.to_string()))?;
    serde_json::from_value(crate::load_json_url(&url, None).await?)
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse CPAN data: {}", e)))
}

/// Loads the CPAN distributions that most others depend on, starting with the
/// one that has the most
pub async fn load_top_cpan_distributions(
    limit: u32,
) -> Result<Vec<CpanDistribution>, ProviderError> {
    let url: url::Url = format!(
        "https://fastapi.metacpan.org/v1/distribution/_search\
         ?size={limit}&sort=river.total:desc&_source=name,river"
    )
    .parse()
    .map_err(|e: url::ParseError| ProviderError::Other(e.to_string()))?;
    parse_cpan_search(crate::load_json_url(&url, None).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_meta_yml_resources_wrong_types() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("META.yml");
        std::fs::write(
            &path,
            r#"---
name: Test-Module
resources:
  bugtracker: 123
  homepage: true
  repository:
    - not
    - a
    - string
"#,
        )
        .unwrap();
        let result = super::guess_from_meta_yml(&path, &super::GuesserSettings::default()).unwrap();
        // Name should parse, resources with wrong types should be skipped
        assert!(result
            .iter()
            .any(|d| matches!(&d.datum, super::UpstreamDatum::Name(n) if n == "Test-Module")));
        assert!(!result
            .iter()
            .any(|d| matches!(&d.datum, super::UpstreamDatum::BugDatabase(_))));
        assert!(!result
            .iter()
            .any(|d| matches!(&d.datum, super::UpstreamDatum::Homepage(_))));
        assert!(!result
            .iter()
            .any(|d| matches!(&d.datum, super::UpstreamDatum::Repository(_))));
    }

    #[test]
    fn test_cpan_release() {
        let text = include_str!("../testdata/cpan.json");
        let release: CpanRelease = serde_json::from_str(text).unwrap();
        let metadata = UpstreamMetadata::from(release);
        let mut data: Vec<_> = metadata.iter().map(|d| d.datum.clone()).collect();
        data.sort_by_key(|d| d.field());
        assert_eq!(
            vec![
                UpstreamDatum::Archive("CPAN".to_string()),
                UpstreamDatum::BugDatabase(
                    "https://rt.cpan.org/Public/Dist/Display.html?Name=Moo".to_string()
                ),
                UpstreamDatum::BugSubmit("mailto:bug-Moo@rt.cpan.org".to_string()),
                UpstreamDatum::Download(
                    "https://cpan.metacpan.org/authors/id/H/HA/HAARG/Moo-2.005005.tar.gz"
                        .to_string()
                ),
                UpstreamDatum::Name("Moo".to_string()),
                UpstreamDatum::Repository("https://github.com/moose/Moo.git".to_string()),
                UpstreamDatum::RepositoryBrowse("https://github.com/moose/Moo".to_string()),
                UpstreamDatum::Summary(
                    "Minimalist Object Orientation (with Moose compatibility)".to_string()
                ),
                UpstreamDatum::Version("2.005005".to_string()),
            ],
            data
        );
    }

    #[test]
    fn test_cpan_release_without_resources() {
        let release: CpanRelease = serde_json::from_value(serde_json::json!({
            "distribution": "Foo",
            "name": "Foo-1.10",
            "version": 1.1,
            "abstract": null,
            "download_url": "https://cpan.metacpan.org/Foo-1.0.tar.gz",
        }))
        .unwrap();
        let metadata = UpstreamMetadata::from(release);
        assert_eq!(None, metadata.repository());
        assert_eq!(Some("1.10"), metadata.version());
    }

    #[test]
    fn test_cpan_release_without_version() {
        let release: CpanRelease = serde_json::from_value(serde_json::json!({
            "distribution": "Foo",
            "name": "Foo-",
            "download_url": "https://cpan.metacpan.org/foo.tar.gz",
        }))
        .unwrap();
        assert_eq!(None, release.version());
    }

    #[test]
    fn test_parse_cpan_search() {
        let data = serde_json::json!({
            "hits": {
                "total": 2,
                "hits": [
                    {"_source": {"name": "Moose", "river": {"immediate": 3, "total": 4}}},
                    {"_source": {"name": "Foo-Bar"}},
                ],
            },
        });
        assert_eq!(
            parse_cpan_search(data).unwrap(),
            vec![
                CpanDistribution {
                    name: "Moose".to_string(),
                    river: Some(CpanRiver {
                        immediate: 3,
                        total: 4
                    }),
                },
                CpanDistribution {
                    name: "Foo-Bar".to_string(),
                    river: None,
                },
            ]
        );
        assert!(parse_cpan_search(serde_json::json!({"message": "error"})).is_err());
    }
}
