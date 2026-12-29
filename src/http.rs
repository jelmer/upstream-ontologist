#[cfg(feature = "r-description")]
use crate::HTTPJSONError;
use std::time::Duration;

// Too aggressive?
const DEFAULT_URLLIB_TIMEOUT: u64 = 3;

/// Builds an HTTP client with default settings for upstream metadata fetching
pub fn build_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(crate::USER_AGENT)
        .timeout(Duration::from_secs(DEFAULT_URLLIB_TIMEOUT))
}

/// The package indexes of registries are several megabytes.
#[cfg(feature = "r-description")]
const INDEX_TIMEOUT: Duration = Duration::from_secs(120);

/// Load a package index
#[cfg(feature = "r-description")]
pub(crate) async fn load_text(url: &str) -> Result<String, HTTPJSONError> {
    let client = build_client()
        .timeout(INDEX_TIMEOUT)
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
