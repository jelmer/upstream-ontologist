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

/// Error returned when parsing a Dist::Zilla `dist.ini` file fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistIniParseError {
    /// 1-based line number where the error occurred.
    pub line: usize,
    /// Description of the syntax error.
    pub message: String,
}

impl std::fmt::Display for DistIniParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for DistIniParseError {}

/// A section in a Dist::Zilla `dist.ini` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistIniSection {
    /// Plugin or bundle moniker (the part before `/` in `[Package / Name]`).
    pub package: String,
    /// Section name (the part after `/`, or the package moniker if omitted).
    pub name: String,
    /// Key-value properties in order of appearance.
    pub properties: Vec<(String, String)>,
}

impl DistIniSection {
    /// Returns the last value for `key` in this section, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns all values for `key` in this section in order of appearance.
    pub fn get_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.properties
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Parsed Dist::Zilla `dist.ini` file.
///
/// Follows the `Config::INI::Reader` and `Config::MVP::Reader::INI` syntax used
/// by Perl's Dist::Zilla: `;` comments, `=` as the only assignment delimiter,
/// literal values without quote stripping or backslash escapes, `[Package]` and
/// `[Package / Name]` section headers, and repeated keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistIni {
    /// Properties in the root section before the first `[section]` header.
    pub root: Vec<(String, String)>,
    /// Plugin and bundle sections in order of appearance.
    pub sections: Vec<DistIniSection>,
}

impl DistIni {
    /// Parses `dist.ini` contents.
    pub fn parse(input: &str) -> std::result::Result<Self, DistIniParseError> {
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        let mut root = Vec::new();
        let mut sections: Vec<DistIniSection> = Vec::new();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let without_comment = match raw_line.split_once(';') {
                Some((before, _)) => before,
                None => raw_line,
            };
            let line = without_comment.trim();

            if line.is_empty() {
                continue;
            }

            if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                let inner = inner.trim();
                if inner.is_empty() {
                    return Err(DistIniParseError {
                        line: line_no,
                        message: "empty section header".to_string(),
                    });
                }
                let (package, name) = match inner.split_once('/') {
                    Some((pkg, name)) => {
                        let pkg = pkg.trim();
                        if pkg.is_empty() {
                            return Err(DistIniParseError {
                                line: line_no,
                                message: "empty package in section header".to_string(),
                            });
                        }
                        let name = name.trim();
                        let name = if name.is_empty() { pkg } else { name };
                        (pkg.to_string(), name.to_string())
                    }
                    None => (inner.to_string(), inner.to_string()),
                };
                sections.push(DistIniSection {
                    package,
                    name,
                    properties: Vec::new(),
                });
                continue;
            }

            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim();
                let value = value.trim();
                if key.is_empty() {
                    return Err(DistIniParseError {
                        line: line_no,
                        message: "empty property name".to_string(),
                    });
                }
                let entry = (key.to_string(), value.to_string());
                match sections.last_mut() {
                    Some(section) => section.properties.push(entry),
                    None => root.push(entry),
                }
                continue;
            }

            return Err(DistIniParseError {
                line: line_no,
                message: format!("syntax error: {:?}", raw_line),
            });
        }

        Ok(Self { root, sections })
    }

    /// Returns the last value for `key` in the root section, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.root
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns all values for `key` in the root section in order of appearance.
    pub fn get_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.root
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns all sections matching `package`.
    pub fn sections_by_package<'a>(
        &'a self,
        package: &'a str,
    ) -> impl Iterator<Item = &'a DistIniSection> {
        self.sections.iter().filter(move |s| s.package == package)
    }

    /// Returns the last value for `key` in sections matching `package`.
    pub fn get_from_package(&self, package: &str, key: &str) -> Option<&str> {
        self.sections
            .iter()
            .rev()
            .filter(|s| s.package == package)
            .find_map(|s| s.get(key))
    }
}

impl std::str::FromStr for DistIni {
    type Err = DistIniParseError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Extracts upstream metadata from Dist::Zilla dist.ini file
pub fn guess_from_dist_ini(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let contents = std::fs::read_to_string(path)?;
    let parser = DistIni::parse(&contents)
        .map_err(|e| ProviderError::ParseError(format!("Error parsing dist.ini: {}", e)))?;

    let meta_resource = |key: &str| {
        parser
            .sections
            .iter()
            .rev()
            .filter(|s| {
                s.package == "MetaResources" || s.package == "=Dist::Zilla::Plugin::MetaResources"
            })
            .find_map(|s| s.get(key))
    };

    let mut upstream_data: Vec<UpstreamDatumWithMetadata> = Vec::new();

    if let Some(name) = parser.get("name") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(name.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(version) = parser.get("version") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Version(version.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(summary) = parser.get("abstract") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Summary(summary.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(bugtracker) = meta_resource("bugtracker.web") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::BugDatabase(bugtracker.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(repository) = meta_resource("repository.url") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Repository(repository.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(license) = parser.get("license") {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::License(license.to_string()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let (Some(year), Some(holder)) =
        (parser.get("copyright_year"), parser.get("copyright_holder"))
    {
        upstream_data.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Copyright(format!("{} {}", year, holder)),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(dist_name) = parser.get("name") {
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
    // The name of the main module, as passed to WriteMakefile.
    let makemaker_name_regex = regex!(r#"(?:^|[\s({,])['"]?NAME['"]?\s*=>\s*['"]([\w:]+)['"]"#);
    let repository_regex = regex!("repository '([^'\"]+)';$");

    for line in reader.lines().map_while(Result::ok) {
        let captures = name_regex
            .captures(&line)
            .or_else(|| makemaker_name_regex.captures(&line));
        if let Some(captures) = captures {
            let name = captures[1].replace("::", "-");
            dist_name = Some(name.clone());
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

/// Loads information about a CPAN distribution from the MetaCPAN API
pub async fn load_cpan_distribution(distribution: &str) -> Result<CpanDistribution, ProviderError> {
    let url: url::Url = format!("https://fastapi.metacpan.org/v1/distribution/{distribution}")
        .parse()
        .map_err(|e: url::ParseError| ProviderError::Other(e.to_string()))?;
    serde_json::from_value(crate::load_json_url(&url, None).await?)
        .map_err(|e| ProviderError::ParseError(format!("Failed to parse CPAN data: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn makefile_pl_names(text: &str) -> Vec<String> {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("Makefile.PL");
        std::fs::write(&path, text).unwrap();
        guess_from_makefile_pl(&path, &GuesserSettings::default())
            .unwrap()
            .into_iter()
            .map(|d| match d.datum {
                UpstreamDatum::Name(name) => name,
                datum => panic!("unexpected {:?}", datum),
            })
            .collect()
    }

    #[test]
    fn test_makefile_pl_module_install() {
        assert_eq!(makefile_pl_names("name 'Foo-Bar';\n"), ["Foo-Bar"]);
    }

    #[test]
    fn test_makefile_pl_makemaker() {
        for text in [
            "WriteMakefile (\n    NAME => 'Foo::Bar',\n    VERSION_FROM => $pm,\n);\n",
            "WriteMakefile('NAME' => \"Foo::Bar\", 'VERSION' => '1.0');\n",
        ] {
            assert_eq!(makefile_pl_names(text), ["Foo-Bar"]);
        }
    }

    #[test]
    fn test_makefile_pl_other_names() {
        let text = "my %WriteMakefileArgs = (\n  \"DISTNAME\" => \"libfoo\",\n  \
                    \"NAME\" => $name,\n  FILENAME => 'foo',\n);\n";
        assert_eq!(makefile_pl_names(text), Vec::<String>::new());
    }

    #[test]
    fn test_dist_ini_parse() {
        let input = "\
; leading comment
name = Foo-Bar ; inline comment
author = Alice <alice@example.com>
author = Bob <bob@example.com>
abstract = Support C# and \"quoted\" 'values' with \\backslash

[@Filter / Basic]
:version = 0.606
-bundle = @Basic
-remove = License
-remove = Readme

[Prereqs / RuntimeRequires]
Scalar::Util = 1.20
perl = 5.008

[MakeMaker::Awesome]
WriteMakefile_arg = 'OBJECT' => 'eol.o'
empty =
";
        let ini = DistIni::parse(input).unwrap();
        assert_eq!(ini.get("name"), Some("Foo-Bar"));
        assert_eq!(
            ini.get_all("author").collect::<Vec<_>>(),
            vec!["Alice <alice@example.com>", "Bob <bob@example.com>"]
        );
        assert_eq!(
            ini.get("abstract"),
            Some("Support C# and \"quoted\" 'values' with \\backslash")
        );
        assert_eq!(ini.sections.len(), 3);
        assert_eq!(ini.sections[0].package, "@Filter");
        assert_eq!(ini.sections[0].name, "Basic");
        assert_eq!(ini.sections[0].get(":version"), Some("0.606"));
        assert_eq!(ini.sections[0].get("-bundle"), Some("@Basic"));
        assert_eq!(
            ini.sections[0].get_all("-remove").collect::<Vec<_>>(),
            vec!["License", "Readme"]
        );
        assert_eq!(ini.sections[1].package, "Prereqs");
        assert_eq!(ini.sections[1].name, "RuntimeRequires");
        assert_eq!(ini.sections[1].get("Scalar::Util"), Some("1.20"));
        assert_eq!(ini.sections[1].get("perl"), Some("5.008"));
        assert_eq!(ini.sections[2].package, "MakeMaker::Awesome");
        assert_eq!(ini.sections[2].name, "MakeMaker::Awesome");
        assert_eq!(
            ini.sections[2].get("WriteMakefile_arg"),
            Some("'OBJECT' => 'eol.o'")
        );
        assert_eq!(ini.sections[2].get("empty"), Some(""));
    }

    #[test]
    fn test_dist_ini_parse_errors() {
        assert_eq!(
            DistIni::parse("not an assignment").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "syntax error: \"not an assignment\"".to_string(),
            }
        );
        assert_eq!(
            DistIni::parse("# hash is not a comment").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "syntax error: \"# hash is not a comment\"".to_string(),
            }
        );
        assert_eq!(
            DistIni::parse("[]").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "empty section header".to_string(),
            }
        );
        assert_eq!(
            DistIni::parse("[ / Name]").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "empty package in section header".to_string(),
            }
        );
        assert_eq!(
            DistIni::parse("= value").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "empty property name".to_string(),
            }
        );
        assert_eq!(
            DistIni::parse("[unclosed").unwrap_err(),
            DistIniParseError {
                line: 1,
                message: "syntax error: \"[unclosed\"".to_string(),
            }
        );
    }

    #[test]
    fn test_guess_from_dist_ini_plugin_version() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("dist.ini");
        std::fs::write(
            &path,
            "version=0.341

name=IPC-System-Options

[@Filter]
bundle=@Author::PERLANCAR
:version=0.606
",
        )
        .unwrap();
        let data = guess_from_dist_ini(&path, &GuesserSettings::default()).unwrap();
        assert_eq!(
            data.into_iter().map(|d| d.datum).collect::<Vec<_>>(),
            vec![
                UpstreamDatum::Name("IPC-System-Options".to_string()),
                UpstreamDatum::Version("0.341".to_string()),
            ]
        );
    }

    #[test]
    fn test_guess_from_dist_ini_named_meta_resources() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("dist.ini");
        std::fs::write(
            &path,
            "name = Foo-Bar

[MetaResources / Custom]
bugtracker.web = https://example.com/bugs
repository.url = https://example.com/repo.git
",
        )
        .unwrap();
        let data = guess_from_dist_ini(&path, &GuesserSettings::default()).unwrap();
        assert_eq!(
            data.into_iter().map(|d| d.datum).collect::<Vec<_>>(),
            vec![
                UpstreamDatum::Name("Foo-Bar".to_string()),
                UpstreamDatum::BugDatabase("https://example.com/bugs".to_string()),
                UpstreamDatum::Repository("https://example.com/repo.git".to_string()),
            ]
        );
    }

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
    fn test_parse_cpan_distribution() {
        let parse = |data| serde_json::from_value::<CpanDistribution>(data).unwrap();
        assert_eq!(
            parse(serde_json::json!({
                "name": "Moose",
                "river": {"bucket": 1, "immediate": 3, "total": 4},
            })),
            CpanDistribution {
                name: "Moose".to_string(),
                river: Some(CpanRiver {
                    immediate: 3,
                    total: 4
                }),
            }
        );
        assert_eq!(parse(serde_json::json!({"name": "Foo-Bar"})).river, None);
    }
}
