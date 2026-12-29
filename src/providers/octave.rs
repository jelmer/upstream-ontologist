//! See <https://docs.octave.org/latest/The-DESCRIPTION-File.html>

use crate::{
    vcs, Certainty, GuesserSettings, Person, ProviderError, UpstreamDatum,
    UpstreamDatumWithMetadata,
};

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
}
