//! S3-compatible object storage: the values of the sign-in form, the rclone
//! options, and the errors of the sign-in.
//!
//! The user types the server address, an optional region, the bucket (with
//! an optional folder in it), and an access key. The account syncs the
//! bucket, or the folder in it (`Account::remote_path`). The bucket must
//! exist: DriveCraft never makes one (`no_check_bucket`).
//!
//! S3 has no session: rclone signs each request with the keys. So the keys
//! stay in DriveCraft's rclone file, like the app password of Nextcloud.
//! rclone keeps the secret key in plain text there (its option is not a
//! password option, so `obscure` does not change it). Only the user can read
//! the file (`rclone::make_private`).
//!
//! rclone keeps the modification time of each file in its metadata
//! (`X-Amz-Meta-Mtime`), and gives the MD5 hash, also for large files that
//! it uploads in parts. So bisync can find the newer version.

use crate::i18n::later;

/// The highest number of characters of a region, for example
/// "ap-southeast-2" or "us-west-004".
const MAX_REGION: usize = 32;

/// The address of an S3 server, as `https://host[:port]`. An address without
/// `https://` gets it. Plain `http` is accepted only for this computer (a
/// test server). None for a value that is not a server address, or that has
/// a path: the bucket is a field of its own.
pub fn endpoint(input: &str) -> Option<String> {
    let url = crate::nextcloud::server(input)?;
    let host = url.split_once("://")?.1;
    let port_ok = match host.rsplit_once(':') {
        Some((_, port)) => port.parse::<u16>().is_ok_and(|p| p > 0),
        None => true,
    };
    (!host.contains('/') && port_ok).then_some(url)
}

/// A region, for example "eu-central-1". Empty is valid: then rclone signs
/// with "us-east-1", or DriveCraft finds the region in the address
/// (`region_of`). The case does not change: a server of its own (MinIO)
/// can have a region such as "Lab_East", and the signature uses it.
pub fn region(input: &str) -> Option<String> {
    let region = input.trim();
    (region.len() <= MAX_REGION
        && region
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then(|| region.to_string())
}

/// The bucket and an optional folder in it, as `bucket` or
/// `bucket/folder/sub`, without slashes at the ends. The bucket name has the
/// characters that S3 accepts (3 to 63: letters, digits, `.`, `-`, `_`).
/// The folder has no empty part, no `.` or `..`, and no `:` (rclone reads a
/// colon as a remote name). None for a value that is not valid.
pub fn bucket_path(input: &str) -> Option<String> {
    let path = input.trim().trim_matches('/');
    let (bucket, folder) = path.split_once('/').unwrap_or((path, ""));
    let bucket_ok = (3..=63).contains(&bucket.len())
        && bucket
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && !bucket.starts_with(['.', '-'])
        && !bucket.ends_with(['.', '-']);
    (bucket_ok && folder_in_bucket(folder)).then(|| path.to_string())
}

/// True for the folder in a bucket, or in an SMB share (`smb::share_path`):
/// empty, or a path without an empty part, `.`, `..`, `:`, and `\`.
pub fn folder_in_bucket(folder: &str) -> bool {
    folder.is_empty()
        || folder.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.trim() == part
                && !part
                    .chars()
                    .any(|c| c.is_control() || c == ':' || c == '\\')
        })
}

/// True for an access key ID: not empty, with no white space and no control
/// characters.
pub fn key_id(input: &str) -> bool {
    let input = input.trim();
    !input.is_empty() && !input.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The host of an address that `endpoint` accepted.
fn host(endpoint: &str) -> &str {
    let rest = endpoint.split_once("://").map_or(endpoint, |(_, r)| r);
    rest.split(':').next().unwrap_or(rest)
}

/// The value of rclone's `provider` option for a server address. rclone
/// knows the special behavior of each service. A server that DriveCraft
/// does not know (MinIO, Ceph, Garage, …) gets "Other".
pub fn vendor(endpoint: &str) -> &'static str {
    let host = host(endpoint);
    let ends = |suffix: &str| host.ends_with(suffix);
    if ends(".amazonaws.com") {
        "AWS"
    } else if ends(".r2.cloudflarestorage.com") {
        "Cloudflare"
    } else if ends(".wasabisys.com") {
        "Wasabi"
    } else if ends(".your-objectstorage.com") {
        "Hetzner"
    } else if ends(".digitaloceanspaces.com") {
        "DigitalOcean"
    } else if ends(".scw.cloud") {
        "Scaleway"
    } else if ends(".s3.synologyc2.net") {
        "Synology"
    } else {
        "Other"
    }
}

/// The region in the address of a known service, for a sign-in without a
/// region. Signed requests need the correct region on most services.
pub fn region_of(endpoint: &str) -> Option<String> {
    let host = host(endpoint);
    let parts: Vec<&str> = host.split('.').collect();
    let at = |i: usize| {
        parts
            .get(i)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
    };
    match vendor(endpoint) {
        // s3.eu-central-1.amazonaws.com, s3.amazonaws.com (us-east-1).
        "AWS" | "Wasabi" if parts.len() == 3 => Some("us-east-1".into()),
        "AWS" | "Wasabi" => at(parts.len() - 3),
        // <account>.r2.cloudflarestorage.com.
        "Cloudflare" => Some("auto".into()),
        // fsn1.your-objectstorage.com, fra1.digitaloceanspaces.com.
        "Hetzner" | "DigitalOcean" => at(parts.len() - 3),
        // s3.fr-par.scw.cloud.
        "Scaleway" => at(parts.len() - 3),
        // eu-002.s3.synologyc2.net (Synology C2 Object Storage).
        "Synology" => at(parts.len() - 4),
        // s3.us-west-004.backblazeb2.com.
        _ if host.ends_with(".backblazeb2.com") && parts.len() == 4 => at(1),
        _ => None,
    }
}

/// An S3 error code in an rclone error, for example "AccessDenied".
fn has_code(error: &str, code: &str) -> bool {
    error.contains(&format!("api error {code}:"))
}

/// A clear reason for an error of the bucket check at the sign-in, in
/// English (the caller translates it). None for an error that DriveCraft
/// does not know: then the caller shows the error of rclone.
pub fn explain(error: &str) -> Option<&'static str> {
    if has_code(error, "InvalidAccessKeyId") || has_code(error, "SignatureDoesNotMatch") {
        Some(later(
            "the access key ID or the secret access key is not correct",
        ))
    } else if has_code(error, "AccessDenied") {
        Some(later(
            "this access key has no permission to read the bucket",
        ))
    } else if error.contains("directory not found") || has_code(error, "NoSuchBucket") {
        Some(later(
            "the bucket does not exist. Make it on the website of your provider. \
             DriveCraft does not make buckets",
        ))
    } else if [
        "AuthorizationHeaderMalformed",
        "PermanentRedirect",
        "IllegalLocationConstraint",
    ]
    .iter()
    .any(|c| has_code(error, c))
        || error.contains("StatusCode: 301")
    {
        Some(later(
            "the region or the server address is not correct for this bucket",
        ))
    } else if error.contains("request send failed") {
        Some(later(
            "no connection to the server. Check the server address",
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_checked() {
        for (input, expected) in [
            (
                "s3.eu-central-1.amazonaws.com",
                "https://s3.eu-central-1.amazonaws.com",
            ),
            (" https://S3.Example.com/ ", "https://s3.example.com"),
            ("http://localhost:9000", "http://localhost:9000"),
            (
                "https://minio.example.com:9000",
                "https://minio.example.com:9000",
            ),
        ] {
            assert_eq!(endpoint(input).as_deref(), Some(expected), "{input}");
        }
        for input in [
            "",
            "http://s3.example.com",
            "https://s3.example.com/bucket",
            "--config=/etc/x",
            "https://user:pw@s3.example.com",
            "https://minio.example.com:65536",
            "https://minio.example.com:0",
        ] {
            assert_eq!(endpoint(input), None, "{input}");
        }
    }

    #[test]
    fn buckets_and_folders_are_checked() {
        for (input, expected) in [
            ("photos", "photos"),
            (" /photos/ ", "photos"),
            ("my.bucket-1/Backup/2026", "my.bucket-1/Backup/2026"),
            ("bucket/Mein Ordner", "bucket/Mein Ordner"),
        ] {
            assert_eq!(bucket_path(input).as_deref(), Some(expected), "{input}");
        }
        for input in [
            "",
            "ab",
            "-bucket",
            "bucket-",
            "my bucket",
            "bucket//x",
            "bucket/../other",
            "bucket/./x",
            "bucket:x",
            "bucket/a:b",
            "bucket/ x",
            &"b".repeat(64),
        ] {
            assert_eq!(bucket_path(input), None, "{input}");
        }
    }

    #[test]
    fn regions_and_keys_are_checked() {
        assert_eq!(region(" eu-central-1 ").as_deref(), Some("eu-central-1"));
        assert_eq!(region("Lab_East").as_deref(), Some("Lab_East"));
        assert_eq!(region("").as_deref(), Some(""));
        assert_eq!(region("eu central"), None);
        assert_eq!(region("x,endpoint=y"), None);
        assert!(key_id(" AKIAIOSFODNN7EXAMPLE "));
        assert!(!key_id(""));
        assert!(!key_id("AKIA EXAMPLE"));
    }

    #[test]
    fn known_services_get_their_provider_and_region() {
        for (url, vendor_name, region) in [
            (
                "https://s3.eu-central-1.amazonaws.com",
                "AWS",
                Some("eu-central-1"),
            ),
            ("https://s3.amazonaws.com", "AWS", Some("us-east-1")),
            (
                "https://abc123.r2.cloudflarestorage.com",
                "Cloudflare",
                Some("auto"),
            ),
            (
                "https://s3.eu-west-1.wasabisys.com",
                "Wasabi",
                Some("eu-west-1"),
            ),
            (
                "https://fsn1.your-objectstorage.com",
                "Hetzner",
                Some("fsn1"),
            ),
            (
                "https://fra1.digitaloceanspaces.com",
                "DigitalOcean",
                Some("fra1"),
            ),
            ("https://s3.fr-par.scw.cloud", "Scaleway", Some("fr-par")),
            (
                "https://eu-002.s3.synologyc2.net",
                "Synology",
                Some("eu-002"),
            ),
            (
                "https://us-001.s3.synologyc2.net",
                "Synology",
                Some("us-001"),
            ),
            (
                "https://s3.us-west-004.backblazeb2.com",
                "Other",
                Some("us-west-004"),
            ),
            ("http://localhost:9000", "Other", None),
            ("https://minio.example.com", "Other", None),
        ] {
            assert_eq!(vendor(url), vendor_name, "{url}");
            assert_eq!(region_of(url).as_deref(), region, "{url}");
        }
    }

    #[test]
    fn sign_in_errors_get_a_reason() {
        // Errors of rclone v1.76.0 with MinIO.
        let reason = |e: &str| explain(e).unwrap_or_default();
        assert!(
            reason(
                "error in ListJSON: operation error S3: ListObjects, https response error \
             StatusCode: 403, RequestID: 1, HostID: 2, api error InvalidAccessKeyId: The \
             Access Key Id you provided does not exist in our records."
            )
            .contains("not correct")
        );
        assert!(
            reason(
                "operation error S3: ListObjects, https response error StatusCode: 403, api error \
             SignatureDoesNotMatch: The request signature we calculated does not match"
            )
            .contains("not correct")
        );
        assert!(reason("api error AccessDenied: Access Denied.").contains("permission"));
        assert!(reason("error in ListJSON: directory not found").contains("does not exist"));
        assert!(
            reason(
                "api error AuthorizationHeaderMalformed: the region 'us-east-1' is wrong; \
             expecting 'eu-west-1'"
            )
            .contains("region")
        );
        assert!(
            reason(
                "operation error S3: ListObjects, exceeded maximum number of attempts, 1, https \
             response error StatusCode: 0, request send failed, dial tcp: connection refused"
            )
            .contains("no connection")
        );
        assert_eq!(explain("429 Too Many Requests"), None);
    }
}
