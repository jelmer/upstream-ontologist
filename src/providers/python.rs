use crate::{
    vcs, Certainty, GuesserSettings, Origin, Person, ProviderError, UpstreamDatum,
    UpstreamDatumWithMetadata, UpstreamMetadata,
};
use log::{debug, warn};
use serde::Deserialize;

#[cfg(feature = "pyo3")]
use pyo3::prelude::*;
use std::collections::HashMap;
use std::path::Path;

#[cfg(feature = "python-pkginfo")]
/// Extracts upstream metadata from Python PKG-INFO file
pub async fn guess_from_pkg_info(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let contents = std::fs::read(path)?;
    let dist = python_pkginfo::Metadata::parse(contents.as_slice()).map_err(|e| {
        ProviderError::ParseError(format!("Failed to parse python package metadata: {}", e))
    })?;

    let mut ret = vec![];

    ret.push(UpstreamDatumWithMetadata {
        datum: UpstreamDatum::Name(dist.name),
        certainty: Some(Certainty::Certain),
        origin: Some(path.into()),
    });

    ret.push(UpstreamDatumWithMetadata {
        datum: UpstreamDatum::Version(dist.version),
        certainty: Some(Certainty::Certain),
        origin: Some(path.into()),
    });

    if let Some(homepage) = dist.home_page {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Homepage(homepage),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(summary) = dist.summary {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Summary(summary),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(description) = dist.description {
        ret.extend(parse_python_long_description(
            description.as_str(),
            dist.description_content_type.as_deref(),
            &Origin::Path(path.to_path_buf()),
        )?);
    }

    ret.extend(parse_python_project_urls(
        dist.project_urls
            .iter()
            .filter_map(|k| k.split_once(", "))
            .map(|(k, v)| (k.to_string(), v.to_string())),
        &Origin::Path(path.to_path_buf()),
    ));

    if dist.author.is_some() || dist.author_email.is_some() {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Author(vec![Person {
                name: dist.author,
                email: dist.author_email,
                url: None,
            }]),

            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if dist.maintainer.is_some() || dist.maintainer_email.is_some() {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Maintainer(Person {
                name: dist.maintainer,
                email: dist.maintainer_email,
                url: None,
            }),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(license) = dist.license {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::License(license),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(keywords) = dist.keywords {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Keywords(keywords.split(", ").map(|s| s.to_string()).collect()),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    if let Some(download_url) = dist.download_url {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Download(download_url),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });
    }

    Ok(ret)
}

/// Extracts upstream metadata from Python pyproject.toml file
#[cfg(feature = "pyproject-toml")]
pub fn guess_from_pyproject_toml(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let content = std::fs::read_to_string(path)?;
    let mut ret = Vec::new();

    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, Debug, Clone)]
    pub struct PyProjectToml {
        #[serde(flatten)]
        inner: pyproject_toml::PyProjectToml,
        tool: Option<Tool>,
    }

    #[derive(Serialize, Deserialize, Debug, Clone)]
    #[serde(rename_all = "kebab-case")]
    pub struct Tool {
        poetry: Option<ToolPoetry>,
    }

    #[derive(Serialize, Deserialize, Debug, Clone)]
    #[serde(rename_all = "kebab-case")]
    pub struct ToolPoetry {
        version: Option<String>,
        description: Option<String>,
        license: Option<String>,
        repository: Option<String>,
        name: String,
        urls: Option<HashMap<String, String>>,
        keywords: Option<Vec<String>>,
        authors: Option<Vec<String>>,
        homepage: Option<String>,
        documentation: Option<String>,
    }

    let pyproject: PyProjectToml =
        toml::from_str(content.as_str()).map_err(|e| ProviderError::ParseError(e.to_string()))?;

    if let Some(inner_project) = pyproject.inner.project {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(inner_project.name),
            certainty: Some(Certainty::Certain),
            origin: Some(path.into()),
        });

        if let Some(version) = inner_project.version {
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Version(version.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        // PEP 621 defines description as a short summary, not the long form.
        if let Some(description) = inner_project.description {
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Summary(description),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(pyproject_toml::License::Spdx(license)) = inner_project.license.as_ref() {
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::License(license.clone()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        fn contact_to_person(contact: &pyproject_toml::Contact) -> Person {
            Person {
                name: contact.name().map(|s| s.to_string()),
                email: contact.email().map(|s| s.to_string()),
                url: None,
            }
        }

        if let Some(authors) = inner_project.authors {
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Author(authors.iter().map(contact_to_person).collect()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(maintainers) = inner_project.maintainers {
            let maintainers: Vec<_> = maintainers.iter().map(contact_to_person).collect();
            let certainty = if maintainers.len() == 1 {
                Certainty::Certain
            } else {
                Certainty::Possible
            };
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Maintainer(maintainers[0].clone()),
                certainty: Some(certainty),
                origin: Some(path.into()),
            });
        }

        if let Some(keywords) = inner_project.keywords {
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Keywords(keywords),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });
        }

        if let Some(urls) = inner_project.urls {
            ret.extend(parse_python_project_urls(
                urls.into_iter(),
                &Origin::Path(path.to_path_buf()),
            ));
        }

        if let Some(classifiers) = inner_project.classifiers {
            ret.extend(parse_python_classifiers(
                classifiers.iter().map(|s| s.as_str()),
                &Origin::Path(path.to_path_buf()),
            ));
        }
    }

    if let Some(tool) = pyproject.tool {
        if let Some(poetry) = tool.poetry {
            if let Some(version) = poetry.version {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Version(version),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(description) = poetry.description {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Summary(description),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(license) = poetry.license {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::License(license),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(repository) = poetry.repository {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Repository(repository),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Name(poetry.name.to_string()),
                certainty: Some(Certainty::Certain),
                origin: Some(path.into()),
            });

            if let Some(urls) = poetry.urls {
                ret.extend(parse_python_project_urls(
                    urls.into_iter(),
                    &Origin::Path(path.to_path_buf()),
                ));
            }

            if let Some(keywords) = poetry.keywords {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Keywords(keywords),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(authors) = poetry.authors {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Author(
                        authors.iter().map(|p| Person::from(p.as_str())).collect(),
                    ),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(homepage) = poetry.homepage {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Homepage(homepage),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }

            if let Some(documentation) = poetry.documentation {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Documentation(documentation),
                    certainty: Some(Certainty::Certain),
                    origin: Some(path.into()),
                });
            }
        }
    }

    Ok(ret)
}

fn parse_python_project_urls(
    urls: impl Iterator<Item = (String, String)>,
    origin: &Origin,
) -> Vec<UpstreamDatumWithMetadata> {
    let mut ret = Vec::new();
    for (url_type, url) in urls {
        match url_type.as_str() {
            "GitHub" | "Repository" | "Source Code" | "Source" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Repository(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "Bug Tracker" | "Bug Reports" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::BugDatabase(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "Documentation" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Documentation(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "Funding" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Funding(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "Homepage" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Homepage(url.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            _u => {
                debug!("Unknown Python project URL type: {}", url_type);
            }
        }
    }
    ret
}

fn parse_python_long_description(
    long_description: &str,
    content_type: Option<&str>,
    origin: &Origin,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    if long_description.is_empty() {
        return Ok(vec![]);
    }
    let content_type = content_type.unwrap_or("text/plain");
    let mut content_type = content_type.split(';').next().unwrap();
    if long_description.contains("-*-restructuredtext-*-") {
        content_type = "text/restructured-text";
    }

    let mut ret = vec![];
    match content_type {
        "text/plain" => {
            let lines = long_description.split('\n').collect::<Vec<_>>();
            if lines.len() > 30 {
                debug!("Long description is too long ({} lines)", lines.len());
                return Ok(vec![]);
            }
            ret.push(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Description(long_description.to_string()),
                certainty: Some(Certainty::Possible),
                origin: Some(origin.clone()),
            });
        }
        "text/restructured-text" | "text/x-rst" => {
            let (description, extra_md) =
                crate::readme::description_from_readme_rst(long_description)
                    .map_err(|e| ProviderError::Other(e.to_string()))?;
            if let Some(description) = description {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Description(description),
                    certainty: Some(Certainty::Possible),
                    origin: Some(Origin::Other(
                        "python long description (restructuredText)".to_string(),
                    )),
                });
            }
            ret.extend(extra_md);
        }
        "text/markdown" => {
            let (description, extra_md) =
                crate::readme::description_from_readme_md(long_description)
                    .map_err(|e| ProviderError::Other(e.to_string()))?;
            if let Some(description) = description {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Description(description),
                    certainty: Some(Certainty::Possible),
                    origin: Some(Origin::Other(
                        "python long description (markdown)".to_string(),
                    )),
                });
            }
            ret.extend(extra_md);
        }
        _ => {
            warn!("Unknown content type: {}", content_type);
        }
    }
    Ok(ret)
}

/// Parses a Python URL to extract upstream metadata
pub async fn parse_python_url(url: &str) -> Vec<UpstreamDatumWithMetadata> {
    let parsed_url = match url::Url::parse(url) {
        Ok(url) => url,
        Err(e) => {
            log::warn!("Failed to parse Python URL {:?}: {}", url, e);
            return vec![];
        }
    };
    let repo = vcs::guess_repo_from_url(&parsed_url, None).await;
    if let Some(repo) = repo {
        return vec![UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Repository(repo),
            certainty: Some(Certainty::Likely),
            origin: None,
        }];
    }

    vec![UpstreamDatumWithMetadata {
        datum: UpstreamDatum::Homepage(url.to_string()),
        certainty: Some(Certainty::Likely),
        origin: None,
    }]
}

#[cfg(feature = "setup-cfg")]
/// Extracts upstream metadata from Python setup.cfg file
pub async fn guess_from_setup_cfg(
    path: &Path,
    _settings: &GuesserSettings,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let setup_cfg =
        ini::Ini::load_from_file(path).map_err(|e| ProviderError::ParseError(e.to_string()))?;

    let metadata = match setup_cfg.section(Some("metadata")) {
        Some(metadata) => metadata,
        None => {
            debug!("No [metadata] section in setup.cfg");
            return Ok(vec![]);
        }
    };

    let origin = Origin::Path(path.to_path_buf());

    let mut ret = vec![];

    for (field, value) in metadata.iter() {
        match field {
            "name" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Name(value.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "version" => {
                // Skip setuptools dynamic version directives like
                // "attr:package.__version__" or "file:VERSION"
                if !value.starts_with("attr:") && !value.starts_with("file:") {
                    ret.push(UpstreamDatumWithMetadata {
                        datum: UpstreamDatum::Version(value.to_string()),
                        certainty: Some(Certainty::Certain),
                        origin: Some(origin.clone()),
                    });
                }
            }
            "url" => {
                ret.extend(parse_python_url(value).await);
            }
            "description" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Summary(value.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "summary" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Summary(value.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "long_description" => {
                if let Some(path) = value.strip_prefix(value) {
                    if path.contains('/') {
                        debug!("Ignoring long_description path: {}", path);
                        continue;
                    }
                    let value = match std::fs::read_to_string(path) {
                        Ok(value) => value,
                        Err(e) => {
                            debug!("Failed to read long_description file: {}", e);
                            continue;
                        }
                    };
                    ret.extend(parse_python_long_description(
                        &value,
                        metadata.get("long_description_content_type"),
                        &origin,
                    )?);
                } else {
                    ret.extend(parse_python_long_description(
                        value,
                        metadata.get("long_description_content_type"),
                        &origin,
                    )?);
                }
            }
            "maintainer" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Maintainer(Person {
                        name: Some(value.to_string()),
                        email: metadata
                            .get("maintainer_email")
                            .or_else(|| metadata.get("maintainer-email"))
                            .map(|s| s.to_string()),
                        url: None,
                    }),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "author" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Author(vec![Person {
                        name: Some(value.to_string()),
                        email: metadata
                            .get("author_email")
                            .or_else(|| metadata.get("author-email"))
                            .map(|s| s.to_string()),
                        url: None,
                    }]),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "project_urls" => {
                let urls = value.split('\n').filter_map(|s| {
                    if s.is_empty() {
                        return None;
                    }
                    let (key, value) = match s.split_once('=') {
                        Some((key, value)) => (key, value),
                        None => {
                            debug!("Invalid project_urls line: {}", s);
                            return None;
                        }
                    };
                    Some((key.to_string(), value.to_string()))
                });
                ret.extend(parse_python_project_urls(urls, &origin));
            }
            "license" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::License(value.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "home-page" => {
                ret.push(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Homepage(value.to_string()),
                    certainty: Some(Certainty::Certain),
                    origin: Some(origin.clone()),
                });
            }
            "long_description_content_type"
            | "maintainer_email"
            | "author_email"
            | "maintainer-email"
            | "author-email" => {
                // Ignore these, they are handled elsewhere
            }
            _ => {
                warn!("Unknown setup.cfg field: {}", field);
            }
        }
    }

    Ok(ret)
}

/// Python script that runs a setup.py up to the configuration stage and
/// prints the resulting metadata as JSON.
///
/// This runs in a separate process: importing setuptools in-process can
/// deadlock against imports in other threads, since setuptools'
/// _distutils_hack imports modules from within a meta path finder while
/// holding the global import lock. It also avoids changing the working
/// directory of the current process.
const RUN_SETUP_PY_SCRIPT: &str = r#"
import json
import sys

# Import setuptools, just in case it replaces distutils
try:
    import setuptools  # noqa: F401
except ImportError:
    pass

from distutils.core import run_setup

out = sys.stdout
# Keep anything setup.py prints out of the JSON output.
sys.stdout = sys.stderr
result = run_setup(sys.argv[1], stop_after="config")
metadata = getattr(result, "metadata", None)
json.dump({
    "name": result.get_name(),
    "version": result.get_version(),
    "url": result.get_url(),
    "download_url": result.get_download_url(),
    "license": result.get_license(),
    "contact": result.get_contact(),
    "contact_email": result.get_contact_email(),
    "description": result.get_description(),
    "long_description": result.get_long_description(),
    "long_description_content_type": getattr(
        result, "long_description_content_type", None),
    "project_urls": getattr(metadata, "project_urls", None),
}, out)
"#;

#[derive(Deserialize)]
struct SetupPyResult {
    name: Option<String>,
    version: Option<String>,
    url: Option<String>,
    download_url: Option<String>,
    license: Option<String>,
    contact: Option<String>,
    contact_email: Option<String>,
    description: Option<String>,
    long_description: Option<String>,
    long_description_content_type: Option<String>,
    project_urls: Option<HashMap<String, String>>,
}

/// Run setup.py with the interpreter from the `PYTHON` environment variable,
/// falling back to `python3`.
async fn guess_from_setup_py_executed(
    path: &Path,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    let path = std::path::absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| ProviderError::Other(format!("{} has no parent", path.display())))?;
    let python = std::env::var_os("PYTHON")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "python3".into());
    let output = tokio::process::Command::new(&python)
        .arg("-c")
        .arg(RUN_SETUP_PY_SCRIPT)
        .arg(&path)
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| {
            ProviderError::Other(format!(
                "Failed to run {} (set PYTHON to override): {}",
                python.to_string_lossy(),
                e
            ))
        })?;
    if !output.status.success() {
        return Err(ProviderError::Other(format!(
            "Failed to run setup.py ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let result: SetupPyResult = serde_json::from_slice(&output.stdout)
        .map_err(|e| ProviderError::Other(format!("Failed to parse setup.py metadata: {}", e)))?;

    let origin = Origin::Path(path.clone());
    let mut ret = Vec::new();

    if let Some(name) = result.name {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(name),
            certainty: Some(Certainty::Certain),
            origin: None,
        });
    }

    if let Some(version) = result.version {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Version(version),
            certainty: Some(Certainty::Certain),
            origin: None,
        });
    }

    if let Some(download_url) = result.download_url {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Download(download_url),
            certainty: Some(Certainty::Certain),
            origin: None,
        });
    }

    if let Some(license) = result.license {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::License(license),
            certainty: Some(Certainty::Likely),
            origin: Some(origin.clone()),
        });
    }

    if let Some(contact) = result.contact {
        let contact = match result.contact_email {
            Some(email) => format!("{} <{}>", contact, email),
            None => contact,
        };
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Contact(contact),
            certainty: Some(Certainty::Certain),
            origin: Some(origin.clone()),
        });
    }

    if let Some(description) = result.description {
        ret.push(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Summary(description),
            certainty: Some(Certainty::Certain),
            origin: Some(origin.clone()),
        });
    }

    if let Some(project_urls) = result.project_urls {
        ret.extend(parse_python_project_urls(project_urls.into_iter(), &origin));
    }

    if let Some(long_description) = result.long_description {
        ret.extend(parse_python_long_description(
            long_description.as_str(),
            result.long_description_content_type.as_deref(),
            &origin,
        )?);
    }

    if let Some(url) = result.url {
        ret.extend(parse_python_url(&url).await);
    }

    Ok(ret)
}

/// Extracts upstream metadata from Python setup.py file
///
/// Without the pyo3 feature, setup.py can only be handled when
/// `trust_package` is set, since parsing it requires pyo3.
pub async fn guess_from_setup_py(
    path: &Path,
    trust_package: bool,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    if trust_package {
        return guess_from_setup_py_executed(path).await;
    }
    #[cfg(feature = "pyo3")]
    {
        guess_from_setup_py_parsed(path).await
    }
    #[cfg(not(feature = "pyo3"))]
    {
        Err(ProviderError::Other(
            "parsing setup.py without executing it requires the pyo3 feature".to_string(),
        ))
    }
}

#[cfg(feature = "pyo3")]
async fn guess_from_setup_py_parsed(
    path: &Path,
) -> std::result::Result<Vec<UpstreamDatumWithMetadata>, ProviderError> {
    Python::initialize();
    let code = match std::fs::read_to_string(path) {
        Ok(setup_text) => setup_text,
        Err(e) => {
            warn!("Failed to read setup.py: {}", e);
            return Err(ProviderError::IoError(e));
        }
    };

    let mut long_description = None;
    let mut ret = Vec::new();
    let mut urls: Vec<String> = vec![];

    Python::attach(|py| {
        let ast = py.import("ast").unwrap();

        // Based on pypi.py in https://github.com/nexB/scancode-toolkit/blob/develop/src/packagedcode/pypi.py
        //
        // Copyright (c) nexB Inc. and others. All rights reserved.
        // ScanCode is a trademark of nexB Inc.
        // SPDX-License-Identifier: Apache-2.0

        let tree = ast.call_method1("parse", (code,))?;
        let mut setup_args: HashMap<String, Py<PyAny>> = HashMap::new();

        let ast_expr = ast.getattr("Expr").unwrap();
        let ast_call = ast.getattr("Call").unwrap();
        let ast_assign = ast.getattr("Assign").unwrap();
        let ast_name = ast.getattr("Name").unwrap();

        for statement in tree.getattr("body")?.try_iter()? {
            let statement = statement?;
            // We only care about function calls or assignments to functions named
            // `setup` or `main`
            if (statement.is_instance(&ast_expr)?
                || statement.is_instance(&ast_call)?
                || statement.is_instance(&ast_assign)?)
                && statement.getattr("value")?.is_instance(&ast_call)?
                && statement
                    .getattr("value")?
                    .getattr("func")?
                    .is_instance(&ast_name)?
                && (statement.getattr("value")?.getattr("func")?.getattr("id")?.extract::<String>()? == "setup" ||
                    // we also look for main as sometimes this is used instead of
                    // setup()
                    statement.getattr("value")?.getattr("func")?.getattr("id")?.extract::<String>()? == "main")
            {
                let value = statement.getattr("value")?;

                // Process the arguments to the setup function
                for kw in value.getattr("keywords")?.try_iter()? {
                    let kw = kw?;
                    let arg_name = kw.getattr("arg")?.extract::<String>()?;

                    setup_args.insert(arg_name, kw.getattr("value")?.unbind());
                }
            }
        }

        // End code from https://github.com/nexB/scancode-toolkit/blob/develop/src/packagedcode/pypi.py

        let ast_constant = ast.getattr("Constant").unwrap();

        let get_str_from_expr = |expr: &Bound<PyAny>| -> Option<String> {
            if expr.is_instance(&ast_constant).ok()? {
                Some(expr.getattr("value").ok()?.extract::<String>().ok()?)
            } else {
                None
            }
        };

        let ast_list = ast.getattr("List").unwrap();
        let ast_tuple = ast.getattr("Tuple").unwrap();
        let ast_set = ast.getattr("Set").unwrap();

        let get_str_list_from_expr = |expr: &Bound<PyAny>| -> Option<Vec<String>> {
            // We collect the elements of a list if the element
            // and tag function calls
            if expr.is_instance(&ast_list).ok()?
                || expr.is_instance(&ast_tuple).ok()?
                || expr.is_instance(&ast_set).ok()?
            {
                let mut ret = Vec::new();
                for elt in expr.getattr("elts").ok()?.try_iter().ok()? {
                    let elt = elt.ok()?;
                    if let Some(value) = get_str_from_expr(&elt) {
                        ret.push(value);
                    } else {
                        return None;
                    }
                }
                Some(ret)
            } else {
                None
            }
        };

        let ast = py.import("ast").unwrap();
        let ast_dict = ast.getattr("Dict").unwrap();

        let get_dict_from_expr = |expr: &Bound<PyAny>| -> Option<HashMap<String, String>> {
            if expr.is_instance(&ast_dict).ok()? {
                let mut ret = HashMap::new();
                let keys = expr.getattr("keys").ok()?;
                let values = expr.getattr("values").ok()?;
                for (key, value) in keys.try_iter().ok()?.zip(values.try_iter().ok()?) {
                    if let Some(key) = get_str_from_expr(&key.ok()?) {
                        if let Some(value) = get_str_from_expr(&value.ok()?) {
                            ret.insert(key, value);
                        } else {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
                Some(ret)
            } else {
                None
            }
        };

        // TODO: what if kw.value is an expression like a call to
        // version=get_version or version__version__

        for (key, value) in setup_args.iter() {
            let value = value.bind(py);
            match key.as_str() {
                "name" => {
                    if let Some(name) = get_str_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Name(name),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into())
                        });
                    }
                }
                "version" => {
                    if let Some(version) = get_str_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Version(version),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into())
                        });
                    }
                }
                "description" => {
                    if let Some(description) = get_str_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Summary(description),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into())
                        });
                    }
                }
                "long_description" => {
                    if let Some(description) = get_str_from_expr(value) {
                        let content_type = setup_args.get("long_description_content_type");
                        let content_type = if let Some(content_type) = content_type {
                            get_str_from_expr(content_type.bind(py))
                        } else {
                            None
                        };
                        long_description = Some((description, content_type));
                    }
                }
                "license" => {
                    if let Some(license) = get_str_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::License(license),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    }
                }
                "download_url" => {
                    if let Some(download_url) = get_str_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Download(download_url),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    }
                }
                "url" => {
                    if let Some(url) = get_str_from_expr(value) {
                        urls.push(url.clone());
                    }
                }
                "project_urls" => {
                    if let Some(project_urls) = get_dict_from_expr(value) {
                        ret.extend(parse_python_project_urls(project_urls.into_iter(), &Origin::Path(path.into())));
                    }
                }
                "maintainer" => {
                    if let Some(maintainer) = get_str_from_expr(value) {
                        let maintainer_email = setup_args.get("maintainer_email");
                        let maintainer_email = if let Some(maintainer_email) = maintainer_email {
                            get_str_from_expr(maintainer_email.bind(py))
                        } else {
                            None
                        };
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Maintainer(Person {
                                name: Some(maintainer),
                                email: maintainer_email,
                                url: None
                            }),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    }
                }
                "author" => {
                    if let Some(author) = get_str_from_expr(value) {
                        let author_email = setup_args.get("author_email");
                        let author_email = if let Some(author_email) = author_email {
                            get_str_from_expr(author_email.bind(py))
                        } else {
                            None
                        };
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Author(vec![Person {
                                name: Some(author),
                                email: author_email,
                                url: None
                            }]),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    } else if let Some(author) = get_str_list_from_expr(value) {
                        let author_emails = setup_args.get("author_email");
                        let author_emails = if let Some(author_emails) = author_emails {
                            get_str_list_from_expr(author_emails.bind(py)).map_or_else(|| vec![None; author.len()], |v| v.into_iter().map(Some).collect())
                        } else {
                            vec![None; author.len()]
                        };
                        let persons = author.into_iter().zip(author_emails.into_iter()).map(|(name, email)| Person {
                            name: Some(name),
                            email,
                            url: None
                        }).collect();
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Author(persons),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    }
                }
                "keywords" => {
                    if let Some(keywords) = get_str_list_from_expr(value) {
                        ret.push(UpstreamDatumWithMetadata {
                            datum: UpstreamDatum::Keywords(keywords),
                            certainty: Some(Certainty::Certain),
                            origin: Some(path.into()),
                        });
                    }
                }
                "classifiers" => {
                    if let Some(classifiers) = get_str_list_from_expr(value) {
                        ret.extend(parse_python_classifiers(classifiers.iter().map(|s| s.as_str()), &Origin::Path(path.into())));
                    }
                }
                // Handled above
                "author_email" | "maintainer_email" => {},
                // Irrelevant
                "rust_extensions" | "data_files" | "packages" | "package_dir" | "entry_points" | "package_data" => {},
                // Irrelevant: dependencies
                t if t.ends_with("_requires") || t.ends_with("_require") => {},
                _ => {
                    warn!("Unknown key in setup.py: {}", key);
                }
            }
        }
        Ok::<(), PyErr>(())
    }).map_err(|e: PyErr| {
        Python::attach(|py| {
        if e.is_instance_of::<pyo3::exceptions::PySyntaxError>(py) {
                warn!("Syntax error while parsing setup.py: {}", e);
                ProviderError::Other(e.to_string())
            } else {
                warn!("Failed to parse setup.py: {}", e);
                ProviderError::Other(e.to_string())
        }
        })
    })?;

    if let Some((description, content_type)) = long_description {
        ret.extend(parse_python_long_description(
            description.as_str(),
            content_type.as_deref(),
            &Origin::Path(path.into()),
        )?);
    }

    for url in urls {
        ret.extend(parse_python_url(url.as_str()).await);
    }

    Ok(ret)
}

fn parse_python_classifiers<'a>(
    classifiers: impl Iterator<Item = &'a str> + 'a,
    origin: &'a Origin,
) -> impl Iterator<Item = UpstreamDatumWithMetadata> + 'a {
    classifiers.filter_map(|classifier| {
        let mut parts = classifier.split(" :: ");
        let category = parts.next()?;
        let subcategory = parts.next()?;
        let value = parts.next()?;
        let certainty = Some(Certainty::Certain);
        let origin = Some(origin.clone());
        match (category, subcategory) {
            ("Development Status", _) => None,
            ("Intended Audience", _) => None,
            ("License", "OSI Approved") => Some(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::License(value.into()),
                certainty,
                origin,
            }),
            ("Natural Language", _) => None,
            ("Operating System", _) => None,
            ("Programming Language", _) => None,
            ("Topic", _) => None,
            _ => {
                warn!("Unknown classifier: {}", classifier);
                None
            }
        }
    })
}

/// PyPI project information from the PyPI API
#[derive(Deserialize)]
pub struct PypiProjectInfo {
    /// Package author name
    pub author: Option<String>,
    /// Package author email
    pub author_email: Option<String>,
    /// Bug tracker URL
    pub bugtrack_url: Option<String>,
    /// PyPI trove classifiers
    pub classifiers: Vec<String>,
    /// Package description
    pub description: String,
    /// Content type of the description (e.g., text/markdown)
    pub description_content_type: Option<String>,
    /// Documentation URL
    pub docs_url: Option<String>,
    /// Package download URL
    pub download_url: Option<String>,
    /// Download statistics
    pub downloads: HashMap<String, isize>,
    /// Whether the project uses dynamic metadata
    pub dynamic: Option<Vec<String>>,
    /// Project homepage URL
    pub home_page: Option<String>,
    /// Package keywords
    pub keywords: Option<String>,
    /// Package license
    pub license: Option<String>,
    /// Package maintainer name
    pub maintainer: Option<String>,
    /// Package maintainer email
    pub maintainer_email: Option<String>,
    /// Package name
    pub name: String,
    /// PyPI package URL
    pub package_url: String,
    /// Target platform
    pub platform: Option<String>,
    /// PyPI project URL
    pub project_url: String,
    /// Additional project URLs
    pub project_urls: Option<HashMap<String, String>>,
    /// Whether the package provides extras
    pub provides_extra: Option<Vec<String>>,
    /// Current release URL
    pub release_url: String,
    /// Distribution requirements
    pub requires_dist: Option<Vec<String>>,
    /// Required Python version
    pub requires_python: Option<String>,
    /// Package summary
    pub summary: Option<String>,
    /// Package version
    pub version: String,
    /// Whether the release is yanked
    pub yanked: Option<bool>,
    /// Reason for yanking the release
    pub yanked_reason: Option<String>,
}

/// Cryptographic digests for a PyPI release
#[derive(Deserialize)]
pub struct Digests {
    /// MD5 hash digest
    pub md5: String,
    /// SHA256 hash digest
    pub sha256: String,
    /// BLAKE2b-256 hash digest
    pub blake2b_256: String,
}

/// Information about a specific PyPI release
#[derive(Deserialize)]
pub struct PypiRelease {
    /// Release comment text
    pub comment_text: Option<String>,
    /// Cryptographic digests for this release
    pub digests: Digests,
    /// Number of downloads
    pub downloads: isize,
    /// Release filename
    pub filename: String,
    /// Whether the release has a signature
    pub has_sig: bool,
    /// MD5 digest of the release file
    pub md5_digest: String,
    /// Package type (e.g., sdist, bdist_wheel)
    pub packagetype: String,
    /// Target Python version
    pub python_version: String,
    /// Required Python version for this release
    pub requires_python: Option<String>,
    /// File size in bytes
    pub size: isize,
    /// Upload timestamp
    pub upload_time: String,
    /// Upload timestamp in ISO 8601 format
    pub upload_time_iso_8601: String,
    /// Download URL for this release
    pub url: String,
    /// Whether this release is yanked
    pub yanked: bool,
    /// Reason for yanking this release
    pub yanked_reason: Option<String>,
}

/// PyPI URL information for a release artifact
#[derive(Deserialize)]
pub struct PypiUrl {
    /// Comment text for this URL
    pub comment_text: Option<String>,
    /// Cryptographic digests for this URL
    pub digests: Digests,
    /// Filename for this URL
    pub filename: String,
    /// Whether this URL has a signature
    pub has_sig: bool,
    /// Package type for this URL
    pub packagetype: String,
    /// Target Python version for this URL
    pub python_version: String,
    /// Required Python version for this URL
    pub requires_python: Option<String>,
    /// File size in bytes for this URL
    pub size: isize,
    /// Upload timestamp for this URL
    pub upload_time: String,
    /// Upload timestamp in ISO 8601 format for this URL
    pub upload_time_iso_8601: String,
    /// The actual download URL
    pub url: String,
    /// Whether this URL release is yanked
    pub yanked: bool,
    /// Reason for yanking this URL release
    pub yanked_reason: Option<String>,
}

/// Known vulnerability in a PyPI release
#[derive(Deserialize)]
pub struct PypiVulnerability {
    /// Identifier in the database that the vulnerability comes from
    pub id: String,
    /// Other identifiers, such as CVE numbers
    pub aliases: Vec<String>,
    /// Description of the vulnerability
    pub details: String,
    /// Versions that the vulnerability is fixed in
    pub fixed_in: Vec<String>,
    /// Page about the vulnerability
    pub link: Option<String>,
    /// Name of the database that the vulnerability comes from
    pub source: String,
    /// Summary of the vulnerability
    pub summary: Option<String>,
    /// When the vulnerability was withdrawn, if it was
    pub withdrawn: Option<String>,
}

/// Complete PyPI project metadata
#[derive(Deserialize)]
pub struct PypiProject {
    /// Project information
    pub info: PypiProjectInfo,
    /// Last serial number for the project
    pub last_serial: isize,
    /// All releases for this project
    pub releases: HashMap<String, Vec<PypiRelease>>,
    /// URLs for the current release
    pub urls: Vec<PypiUrl>,
    /// Known security vulnerabilities
    pub vulnerabilities: Vec<PypiVulnerability>,
}

impl TryInto<UpstreamMetadata> for PypiProject {
    type Error = ProviderError;

    fn try_into(self) -> Result<UpstreamMetadata, Self::Error> {
        let mut metadata = UpstreamMetadata::default();
        if let Some(author) = self.info.author {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Author(vec![Person {
                    name: Some(author),
                    email: self.info.author_email,
                    url: None,
                }]),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Description(self.info.description),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        if let Some(homepage) = self.info.home_page {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Homepage(homepage),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        if let Some(license) = self.info.license {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::License(license),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Name(self.info.name),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        if let Some(maintainer) = self.info.maintainer {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Maintainer(Person {
                    name: Some(maintainer),
                    email: self.info.maintainer_email,
                    url: None,
                }),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        metadata.insert(UpstreamDatumWithMetadata {
            datum: UpstreamDatum::Version(self.info.version),
            certainty: Some(Certainty::Certain),
            origin: None,
        });

        if let Some(keywords) = self.info.keywords {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Keywords(
                    keywords.split(',').map(|s| s.trim().to_string()).collect(),
                ),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        if let Some(urls) = self.info.project_urls {
            metadata.0.extend(parse_python_project_urls(
                urls.into_iter(),
                &Origin::Other("pypi".to_string()),
            ));
        }

        for url_data in self.urls {
            if url_data.packagetype == "sdist" {
                metadata.insert(UpstreamDatumWithMetadata {
                    datum: UpstreamDatum::Download(url_data.url),
                    certainty: Some(Certainty::Certain),
                    origin: None,
                });
            }
        }

        if let Some(summary) = self.info.summary {
            metadata.insert(UpstreamDatumWithMetadata {
                datum: UpstreamDatum::Summary(summary),
                certainty: Some(Certainty::Certain),
                origin: None,
            });
        }

        Ok(metadata)
    }
}

/// Loads PyPI project data from the PyPI JSON API
pub async fn load_pypi_project(name: &str) -> Result<Option<PypiProject>, ProviderError> {
    let http_url = format!("https://pypi.org/pypi/{}/json", name)
        .parse()
        .unwrap();
    let data = crate::load_json_url(&http_url, None).await?;
    let pypi_data: PypiProject =
        serde_json::from_value(data).map_err(|e| crate::ProviderError::Other(e.to_string()))?;
    Ok(Some(pypi_data))
}

/// Retrieves upstream metadata for a Python package from PyPI
pub async fn remote_pypi_metadata(name: &str) -> Result<UpstreamMetadata, ProviderError> {
    let pypi = load_pypi_project(name).await?;

    match pypi {
        Some(pypi) => pypi.try_into(),
        None => Ok(UpstreamMetadata::default()),
    }
}

#[cfg(all(test, feature = "pyproject-toml"))]
mod pyproject_toml_tests {
    use super::*;

    #[test]
    fn test_pep621_description_is_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pyproject.toml");
        std::fs::write(
            &path,
            r#"[project]
name = "markupsafe"
version = "3.0.3"
description = "Safely add untrusted strings to HTML/XML markup."
"#,
        )
        .unwrap();

        let results = guess_from_pyproject_toml(&path, &GuesserSettings::default()).unwrap();

        let summary = results.iter().find_map(|r| match &r.datum {
            UpstreamDatum::Summary(s) => Some(s.as_str()),
            _ => None,
        });
        assert_eq!(
            summary,
            Some("Safely add untrusted strings to HTML/XML markup.")
        );
    }
}

#[cfg(test)]
mod pypi_tests {
    use super::*;

    #[test]
    fn test_pypi_upstream_info() {
        let data = include_str!("../testdata/pypi.json");

        let pypi_data: PypiProject = serde_json::from_str(data).unwrap();

        assert_eq!(pypi_data.info.name, "merge3");
    }

    #[test]
    fn test_parse_project() {
        let project: PypiProject = serde_json::from_value(serde_json::json!({
            "info": {
                "classifiers": [],
                "description": "",
                "downloads": {"last_day": -1, "last_month": -1, "last_week": -1},
                "dynamic": ["License-File"],
                "name": "foo",
                "package_url": "https://pypi.org/project/foo/",
                "project_url": "https://pypi.org/project/foo/",
                "provides_extra": ["crt"],
                "release_url": "https://pypi.org/project/foo/1.0/",
                "summary": null,
                "version": "1.0",
                "yanked": false
            },
            "last_serial": 1,
            "releases": {},
            "urls": [{
                "comment_text": null,
                "digests": {"md5": "", "sha256": "", "blake2b_256": ""},
                "filename": "foo-1.0.tar.gz",
                "has_sig": false,
                "packagetype": "sdist",
                "python_version": "source",
                "size": 1,
                "upload_time": "2026-01-01T00:00:00",
                "upload_time_iso_8601": "2026-01-01T00:00:00Z",
                "url": "https://files.pythonhosted.org/foo-1.0.tar.gz",
                "yanked": false
            }],
            "vulnerabilities": [{
                "aliases": ["CVE-2024-22195"],
                "details": "Details",
                "fixed_in": ["3.1.3"],
                "id": "GHSA-h5c8-rqwp-cp95",
                "link": "https://osv.dev/vulnerability/GHSA-h5c8-rqwp-cp95",
                "source": "osv",
                "summary": null,
                "withdrawn": null
            }]
        }))
        .unwrap();
        assert_eq!(project.info.provides_extra, Some(vec!["crt".to_string()]));
        assert_eq!(project.info.dynamic, Some(vec!["License-File".to_string()]));
        assert_eq!(project.urls[0].comment_text, None);
        assert_eq!(project.vulnerabilities[0].aliases, ["CVE-2024-22195"]);
        assert_eq!(project.vulnerabilities[0].fixed_in, ["3.1.3"]);

        let metadata: UpstreamMetadata = project.try_into().unwrap();
        assert_eq!(metadata.name(), Some("foo"));
        assert_eq!(metadata.summary(), None);
    }
}

#[cfg(all(test, feature = "setup-cfg"))]
mod setup_cfg_tests {
    use super::*;

    #[tokio::test]
    async fn test_setup_cfg_attr_version_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.cfg");
        std::fs::write(
            &path,
            "[metadata]\nname = aiohttp-openmetrics\nversion = attr:aiohttp_openmetrics.__version__\n",
        )
        .unwrap();
        let settings = GuesserSettings::default();
        let results = guess_from_setup_cfg(&path, &settings).await.unwrap();
        assert!(
            results
                .iter()
                .all(|r| !matches!(&r.datum, UpstreamDatum::Version(_))),
            "attr: version directive should not be reported as a version"
        );
        assert!(results
            .iter()
            .any(|r| matches!(&r.datum, UpstreamDatum::Name(_))));
    }

    #[tokio::test]
    async fn test_setup_cfg_static_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.cfg");
        std::fs::write(&path, "[metadata]\nname = mypackage\nversion = 1.2.3\n").unwrap();
        let settings = GuesserSettings::default();
        let results = guess_from_setup_cfg(&path, &settings).await.unwrap();
        let version = results.iter().find_map(|r| match &r.datum {
            UpstreamDatum::Version(v) => Some(v.clone()),
            _ => None,
        });
        assert_eq!(version, Some("1.2.3".to_string()));
    }
}

#[cfg(test)]
mod setup_py_tests {
    use super::*;

    #[cfg(feature = "pyo3")]
    #[tokio::test]
    async fn test_setup_py_parsed_basic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.py");
        std::fs::write(
            &path,
            "from setuptools import setup\n\
             setup(\n\
             \x20   name='mypackage',\n\
             \x20   version='1.2.3',\n\
             \x20   description='A test package',\n\
             \x20   url='https://example.com/mypackage',\n\
             )\n",
        )
        .unwrap();
        let results = guess_from_setup_py(&path, false).await.unwrap();
        let name = results.iter().find_map(|r| match &r.datum {
            UpstreamDatum::Name(v) => Some(v.clone()),
            _ => None,
        });
        assert_eq!(name, Some("mypackage".to_string()));
        let version = results.iter().find_map(|r| match &r.datum {
            UpstreamDatum::Version(v) => Some(v.clone()),
            _ => None,
        });
        assert_eq!(version, Some("1.2.3".to_string()));
    }

    #[tokio::test]
    async fn test_setup_py_executed_prints_to_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.py");
        std::fs::write(
            &path,
            "from setuptools import setup\n\
             print('noise')\n\
             setup(\n\
             \x20   name='mypackage',\n\
             \x20   version='1.2.3',\n\
             \x20   description='A test package',\n\
             )\n",
        )
        .unwrap();
        let results = guess_from_setup_py(&path, true).await.unwrap();
        let data: Vec<_> = results.into_iter().map(|r| r.datum).collect();
        assert_eq!(
            data,
            vec![
                UpstreamDatum::Name("mypackage".to_string()),
                UpstreamDatum::Version("1.2.3".to_string()),
                UpstreamDatum::Summary("A test package".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn test_setup_py_executed_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.py");
        std::fs::write(&path, "raise RuntimeError('broken')\n").unwrap();
        assert!(matches!(
            guess_from_setup_py(&path, true).await,
            Err(ProviderError::Other(_))
        ));
    }
}
