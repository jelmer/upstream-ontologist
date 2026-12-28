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

/// CPAN module information
#[derive(Deserialize)]
pub struct Module {
    /// Numeric version representation
    pub version_numified: f64,
    /// Version string
    pub version: String,
    /// Whether the module is authorized
    pub authorized: bool,
    /// Module name
    pub name: String,
    /// Whether the module is indexed
    pub indexed: bool,
}

/// File statistics for a CPAN module
#[derive(Deserialize)]
pub struct Stat {
    /// User ID
    pub uid: isize,
    /// Modification time
    pub mtime: isize,
    /// File size in bytes
    pub size: isize,
    /// File mode
    pub mode: isize,
    /// Group ID
    pub gid: isize,
}

/// Complete CPAN module metadata
#[derive(Deserialize)]
pub struct CpanModule {
    /// Module maturity level
    pub maturity: String,
    /// Release identifier
    pub release: String,
    /// Author name
    pub author: String,
    /// Source lines of Perl code
    pub slop: isize,
    /// Download URL for the module
    pub download_url: url::Url,
    /// List of modules in this release
    pub module: Vec<Module>,
    /// POD documentation lines
    pub pod_lines: Vec<String>,
    /// Module version
    pub version: String,
    /// Whether the module is deprecated
    pub deprecated: bool,
    /// Nesting level
    pub level: isize,
    /// MIME type of the file
    pub mime: String,
    /// Release date
    pub date: String,
    /// File path within the distribution
    pub path: String,
    /// Distribution name
    pub distribution: String,
    /// POD documentation content
    pub pod: String,
    /// Module name
    pub name: String,
    /// Source lines of code
    pub sloc: isize,
    /// File statistics
    pub stat: Stat,
    /// Numeric version representation
    pub version_numified: f64,
    /// Whether the file is binary
    pub binary: bool,
    /// Unique identifier
    pub id: String,
    /// Whether this is a directory
    pub directory: bool,
    /// Whether the module is indexed
    pub indexed: bool,
    /// Whether the module is authorized
    pub authorized: bool,
}

impl TryFrom<CpanModule> for UpstreamMetadata {
    type Error = crate::ProviderError;

    fn try_from(value: CpanModule) -> Result<Self, Self::Error> {
        let mut metadata = UpstreamMetadata::default();

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(value.name),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Version(value.version),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Homepage(value.download_url.to_string()),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Download(value.download_url.to_string()),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Author(vec![crate::Person::from(value.author.as_str())]),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        Ok(metadata)
    }
}

/// Loads CPAN module data from the MetaCPAN API
pub async fn load_cpan_data(module: &str) -> Result<Option<CpanModule>, crate::ProviderError> {
    let url: url::Url = format!("https://fastapi.metacpan.org/v1/release/{}", module)
        .parse()
        .map_err(|e: url::ParseError| crate::ProviderError::Other(e.to_string()))?;

    let data = crate::load_json_url(&url, None).await?;

    let cpan_module: CpanModule = serde_json::from_value(data).map_err(|e| {
        crate::ProviderError::ParseError(format!("Failed to parse CPAN data: {}", e))
    })?;
    Ok(Some(cpan_module))
}

/// Retrieves upstream metadata for a Perl module from CPAN
pub async fn remote_cpan_data(module: &str) -> Result<UpstreamMetadata, crate::ProviderError> {
    let data = load_cpan_data(module).await?;

    match data {
        Some(data) => data.try_into(),
        None => Ok(UpstreamMetadata::default()),
    }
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
    fn test_load_from_json() {
        let text = include_str!("../testdata/cpan.json");
        let cpan_module: CpanModule = serde_json::from_str(text).unwrap();

        assert_eq!("Parse-Pidl-0.02", cpan_module.release);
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
