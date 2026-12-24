//! Builds the client for AWS S3, Google Cloud Storage or Azure Blob Storage.
//!
//! Credentials come from this process's environment (`AWS_*`, `GOOGLE_*`,
//! `AZURE_*`) or from the cloud's workload identity. They are never read from
//! `export.yml`.

use crate::config::{ObjectStoreConfig, Provider};
use crate::ExportError;
use object_store::{
    aws::AmazonS3Builder, azure::MicrosoftAzureBuilder, gcp::GoogleCloudStorageBuilder, path::Path,
    ClientOptions, ObjectStore, ObjectStoreExt, RetryConfig,
};
use std::sync::Arc;
use std::time::Duration;

/// A bucket plus the key prefix everything is stored under.
#[derive(Clone)]
pub struct Target {
    pub store: Arc<dyn ObjectStore>,
    prefix: String,
    /// Names the destination in cursors and messages. Holds no credential.
    pub destination: String,
}

fn retry() -> RetryConfig {
    // Short: the next pass retries anyway, and other sandboxes are waiting.
    RetryConfig {
        max_retries: 4,
        retry_timeout: Duration::from_secs(30),
        ..RetryConfig::default()
    }
}

impl Target {
    pub fn new(
        store: Arc<dyn ObjectStore>,
        prefix: &str,
        destination: impl Into<String>,
    ) -> Result<Self, ExportError> {
        let prefix = Path::from_url_path(prefix)
            .map_err(|_| ExportError::Store("invalid key prefix".into()))?;
        Ok(Self {
            store,
            prefix: prefix.to_string(),
            destination: destination.into(),
        })
    }

    pub fn from_config(cfg: &ObjectStoreConfig) -> Result<Self, ExportError> {
        let (provider, bucket, prefix) = cfg.target()?;
        // Set explicitly, so `AWS_ALLOW_HTTP` and friends cannot loosen it.
        let http = cfg.allow_http();
        let store: Arc<dyn ObjectStore> = match provider {
            Provider::S3 => {
                let mut b = AmazonS3Builder::from_env()
                    .with_bucket_name(&bucket)
                    .with_allow_http(http)
                    .with_retry(retry());
                if let Some(r) = &cfg.region {
                    b = b.with_region(r);
                }
                if let Some(e) = &cfg.endpoint {
                    b = b.with_endpoint(e);
                }
                Arc::new(b.build()?)
            }
            Provider::Gcs => {
                let mut b = GoogleCloudStorageBuilder::from_env()
                    .with_bucket_name(&bucket)
                    .with_client_options(ClientOptions::new().with_allow_http(http))
                    .with_retry(retry());
                if let Some(e) = &cfg.endpoint {
                    b = b.with_base_url(e.trim_end_matches('/'));
                }
                Arc::new(b.build()?)
            }
            Provider::Azure => {
                let mut b = MicrosoftAzureBuilder::from_env()
                    .with_container_name(&bucket)
                    .with_allow_http(http)
                    .with_retry(retry());
                if let Some(a) = &cfg.account {
                    b = b.with_account(a);
                }
                if let Some(e) = &cfg.endpoint {
                    b = b.with_endpoint(e.trim_end_matches('/').to_owned());
                }
                Arc::new(b.build()?)
            }
        };
        // Two endpoints or accounts can hold a bucket of the same name.
        let mut destination = cfg.url.trim_end_matches('/').to_owned();
        for extra in [&cfg.account, &cfg.endpoint].into_iter().flatten() {
            destination.push_str(&format!(" ({extra})"));
        }
        Self::new(store, &prefix, destination)
    }

    pub fn path(&self, key: &str) -> Result<Path, ExportError> {
        let full = if self.prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{}/{key}", self.prefix)
        };
        // `parse`, not `from`: keys are already percent-encoded.
        Path::parse(full).map_err(|_| ExportError::Store("invalid object key".into()))
    }

    pub async fn put(&self, key: &str, body: Vec<u8>) -> Result<(), ExportError> {
        self.store.put(&self.path(key)?, body.into()).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExportConfig;

    #[test]
    fn builds_every_provider() {
        for body in [
            "{url: 's3://b/p', region: eu-central-1}",
            "{url: 'gs://b/p', endpoint: 'http://127.0.0.1:4443'}",
            "{url: 'az://c/p', account: acct}",
        ] {
            let c = ExportConfig::parse(&format!("object_store: {body}")).unwrap();
            let t = Target::from_config(c.object_store.as_ref().unwrap()).unwrap();
            assert_eq!(t.path("a=b/c%2Fd").unwrap().as_ref(), "p/a=b/c%2Fd");
        }
    }
}
