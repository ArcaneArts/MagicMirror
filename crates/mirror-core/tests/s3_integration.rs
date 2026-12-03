use mirror_core::http_util::valid_loopback_url;
use mirror_core::model::{Digest, ObjectVersion};
use mirror_core::s3::S3Store;
use mirror_core::store::RetainedStore;

#[tokio::test]
async fn test_s3_retained_version_cannot_be_deleted() {
    let endpoint = std::env::var("MIRROR_TEST_S3").unwrap_or_default();
    if endpoint.is_empty() {
        eprintln!("skipping: run scripts/acceptance.py minio to provision a disposable bucket");
        return;
    }
    let bucket = std::env::var("MIRROR_TEST_BUCKET").unwrap_or_default();
    assert!(
        valid_loopback_url(&endpoint)
            && bucket.starts_with("magic-mirror-")
            && bucket.len() == "magic-mirror-".len() + 12,
        "expected disposable local MinIO bucket"
    );
    let store = S3Store::open(
        &endpoint,
        &bucket,
        &std::env::var("MIRROR_S3_ACCESS_KEY").unwrap_or_default(),
        &std::env::var("MIRROR_S3_SECRET_KEY").unwrap_or_default(),
    )
    .expect("open s3");
    let digest = Digest(std::env::var("MIRROR_TEST_DIGEST").unwrap_or_default());
    let version = ObjectVersion {
        version: std::env::var("MIRROR_TEST_VERSION").unwrap_or_default(),
    };
    store.verify(&digest, &version).await.expect("initial verify");
    let (status, body) = store
        .remove_version(&digest, &version)
        .await
        .expect("remove request");
    assert!(
        status == 403 || status == 400,
        "expected MinIO to reject deletion of the held version, got HTTP {}: {}",
        status,
        body
    );
    store
        .verify(&digest, &version)
        .await
        .expect("post-delete-attempt verify");
}
