//! A bucket's settings as rows of the Info dialog; each read fails on its own.

use aws_sdk_s3::types::{LifecycleRule, PublicAccessBlockConfiguration};

use crate::s3::{Failure, Store};
use crate::text::{clean, date};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bucket {
    pub rows: Vec<(String, String)>,
    /// Pretty-printed, cleaned lines; empty without a policy.
    pub policy: Vec<String>,
}

/// The `s3api` commands [`Store::bucket`] sends, for the command log.
pub const COMMANDS: [&str; 8] = [
    "get-bucket-location",
    "get-bucket-versioning",
    "get-bucket-encryption",
    "get-object-lock-configuration",
    "get-public-access-block",
    "get-bucket-policy",
    "get-bucket-policy-status",
    "get-bucket-lifecycle-configuration",
];

impl Store {
    pub async fn bucket(&self, name: &str) -> Bucket {
        let (location, versioning, encryption, lock, block, policy, status, lifecycle) = tokio::join!(
            self.call(name, |c| c.get_bucket_location().bucket(name).send()),
            self.call(name, |c| c.get_bucket_versioning().bucket(name).send()),
            self.call(name, |c| c.get_bucket_encryption().bucket(name).send()),
            self.call(name, |c| c.get_object_lock_configuration().bucket(name).send()),
            self.call(name, |c| c.get_public_access_block().bucket(name).send()),
            self.call(name, |c| c.get_bucket_policy().bucket(name).send()),
            self.call(name, |c| c.get_bucket_policy_status().bucket(name).send()),
            self.call(name, |c| c.get_bucket_lifecycle_configuration().bucket(name).send()),
        );
        let mut rows = Rows::default();

        rows.one(
            "region",
            location.map(|o| match o.location_constraint().map_or("", |l| l.as_str()) {
                // The API's names for the first two regions.
                "" => "us-east-1".into(),
                "EU" => "eu-west-1".into(),
                other => other.into(),
            }),
            &[],
        );

        rows.one(
            "versioning",
            versioning.map(|o| {
                let mut out = o.status().map_or("never enabled", |s| s.as_str()).to_lowercase();
                if o.mfa_delete().is_some_and(|m| m.as_str() == "Enabled") {
                    out += ", MFA delete";
                }
                out
            }),
            &[],
        );

        let (sse, keys) = match encryption {
            Ok(o) => {
                let defaults = o
                    .server_side_encryption_configuration()
                    .map(|c| c.rules())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|r| {
                        Some((r.apply_server_side_encryption_by_default()?, r.bucket_key_enabled()))
                    })
                    .collect::<Vec<_>>();
                let sse = defaults
                    .iter()
                    .map(|(d, key)| {
                        let algorithm = d.sse_algorithm().as_str();
                        if *key == Some(true) { format!("{algorithm}, bucket key") } else { algorithm.into() }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                let keys =
                    defaults.iter().filter_map(|(d, _)| d.kms_master_key_id()).collect::<Vec<_>>().join("; ");
                (Ok(sse), keys)
            }
            Err(e) => (Err(e), String::new()),
        };
        rows.one("encryption", sse, &["ServerSideEncryptionConfigurationNotFoundError"]);
        rows.push("kms key", &keys);

        rows.one(
            "object lock",
            lock.map(|o| {
                let config = o.object_lock_configuration();
                if config.and_then(|c| c.object_lock_enabled()).is_none() {
                    return "off".into();
                }
                let Some(r) = config.and_then(|c| c.rule()).and_then(|r| r.default_retention()) else {
                    return "on, no default retention".into();
                };
                let mode = r.mode().map_or("", |m| m.as_str());
                match (r.days(), r.years()) {
                    (Some(d), _) if d > 0 => format!("on, {mode} for {} by default", plural(d, "day")),
                    (_, Some(y)) if y > 0 => format!("on, {mode} for {} by default", plural(y, "year")),
                    _ => format!("on, {mode} by default"),
                }
            }),
            &["ObjectLockConfigurationNotFoundError"],
        );

        match block {
            Ok(o) => rows
                .many("public access", o.public_access_block_configuration().map(blocks).unwrap_or_default()),
            Err(e) => {
                rows.one("public access", Err::<String, _>(e), &["NoSuchPublicAccessBlockConfiguration"])
            }
        }

        let mut lines = vec![];
        let summary = policy.map(|o| {
            let text = o.policy().unwrap_or_default();
            let Ok(json) = serde_json::from_str::<serde_json::Value>(text) else {
                lines = text.lines().map(clean).collect();
                return "not JSON".into();
            };
            let pretty = serde_json::to_string_pretty(&json).unwrap_or_default();
            lines = pretty.lines().map(clean).collect();
            let statements: i32 = match &json["Statement"] {
                serde_json::Value::Array(a) => i32::try_from(a.len()).unwrap_or(i32::MAX),
                serde_json::Value::Object(_) => 1,
                _ => 0,
            };
            let mut out = plural(statements, "statement");
            match status.ok().and_then(|s| s.policy_status()?.is_public()) {
                Some(true) => out += ", public",
                Some(false) => out += ", not public",
                None => {}
            }
            out
        });
        rows.one("policy", summary, &["NoSuchBucketPolicy"]);

        match lifecycle {
            Ok(o) => rows.many("lifecycle", o.rules().iter().flat_map(rule).collect()),
            Err(e) => rows.one("lifecycle", Err::<String, _>(e), &["NoSuchLifecycleConfiguration"]),
        }

        Bucket { rows: rows.0, policy: lines }
    }
}

#[derive(Default)]
struct Rows(Vec<(String, String)>);

impl Rows {
    fn push(&mut self, label: &str, value: &str) {
        if !value.is_empty() {
            self.0.push((label.into(), clean(value)));
        }
    }

    /// `absent` names the codes that mean the setting was never made.
    fn one(&mut self, label: &str, value: Result<String, Failure>, absent: &[&str]) {
        let value = match value {
            Ok(v) => v,
            Err(e) if absent.contains(&e.code.as_str()) => "none".into(),
            Err(e) if e.denied() => "not allowed".into(),
            Err(e) if ["NotImplemented", "MethodNotAllowed", "501", "405"].contains(&e.code.as_str()) => {
                "not supported here".into()
            }
            Err(e) => e.message,
        };
        self.push(label, &value);
    }

    /// The label on the first line only.
    fn many(&mut self, label: &str, lines: Vec<String>) {
        if lines.is_empty() {
            self.push(label, "none");
        }
        for (i, line) in lines.iter().enumerate() {
            self.push(if i == 0 { label } else { "" }, line);
        }
    }
}

fn plural(n: i32, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn blocks(c: &PublicAccessBlockConfiguration) -> Vec<String> {
    let flags = [
        ("block public ACLs", c.block_public_acls()),
        ("ignore public ACLs", c.ignore_public_acls()),
        ("block public policy", c.block_public_policy()),
        ("restrict public buckets", c.restrict_public_buckets()),
    ];
    if flags.iter().all(|f| f.1 == Some(true)) {
        return vec!["all blocked".into()];
    }
    flags
        .iter()
        .map(|(name, on)| format!("{name}: {}", if *on == Some(true) { "on" } else { "off" }))
        .collect()
}

/// A heading line, then one line per action.
fn rule(r: &LifecycleRule) -> Vec<String> {
    let after = |days: Option<i32>, when: Option<&aws_sdk_s3::primitives::DateTime>| match (days, when) {
        (Some(d), _) => format!("after {}", plural(d, "day")),
        (None, Some(t)) => format!("on {}", date(t.secs()).split(' ').next().unwrap_or_default()),
        (None, None) => String::new(),
    };
    let mut scope = vec![r.status().as_str().to_lowercase()];
    #[allow(deprecated, reason = "older rules carry the prefix outside the filter")]
    let prefix = r.filter().and_then(|f| f.prefix()).or(r.prefix()).unwrap_or_default();
    if !prefix.is_empty() {
        scope.push(format!("prefix {prefix}"));
    }
    if let Some(f) = r.filter() {
        if let Some(t) = f.tag() {
            scope.push(format!("tag {}={}", t.key(), t.value()));
        }
        if f.and().is_some() || f.object_size_greater_than().is_some() || f.object_size_less_than().is_some()
        {
            scope.push("more conditions".into());
        }
    }
    let mut out = vec![format!("{} ({})", r.id().unwrap_or("unnamed"), scope.join(", "))];
    for t in r.transitions() {
        let class = t.storage_class().map_or("", |c| c.as_str());
        out.push(format!("  to {class} {}", after(t.days(), t.date())));
    }
    if let Some(e) = r.expiration() {
        if e.days().is_some() || e.date().is_some() {
            out.push(format!("  expires {}", after(e.days(), e.date())));
        }
        if e.expired_object_delete_marker() == Some(true) {
            out.push("  removes expired delete markers".into());
        }
    }
    for t in r.noncurrent_version_transitions() {
        let class = t.storage_class().map_or("", |c| c.as_str());
        out.push(format!("  old versions to {class} {}", after(t.noncurrent_days(), None)));
    }
    if let Some(e) = r.noncurrent_version_expiration() {
        out.push(format!("  old versions expire {}", after(e.noncurrent_days(), None)));
    }
    if let Some(a) = r.abort_incomplete_multipart_upload() {
        out.push(format!("  aborts uploads {}", after(a.days_after_initiation(), None)));
    }
    out
}

#[cfg(test)]
mod tests {
    use aws_sdk_s3::types::{
        AbortIncompleteMultipartUpload, ExpirationStatus, LifecycleExpiration, LifecycleRuleFilter,
        Transition, TransitionStorageClass,
    };

    use super::*;

    fn failure(code: &str) -> Failure {
        Failure { code: code.into(), message: format!("{code}: why") }
    }

    #[test]
    fn a_failed_read_says_why_in_its_row() {
        let mut rows = Rows::default();
        rows.one("policy", Err(failure("NoSuchBucketPolicy")), &["NoSuchBucketPolicy"]);
        rows.one("region", Err(failure("AccessDenied")), &[]);
        rows.one("lifecycle", Err(failure("NotImplemented")), &[]);
        rows.one("versioning", Err(failure("SlowDown")), &[]);
        let values: Vec<_> = rows.0.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(values, ["none", "not allowed", "not supported here", "SlowDown: why"]);
    }

    #[test]
    fn public_access_lists_flags_unless_all_are_on() {
        let all = PublicAccessBlockConfiguration::builder()
            .block_public_acls(true)
            .ignore_public_acls(true)
            .block_public_policy(true)
            .restrict_public_buckets(true)
            .build();
        assert_eq!(blocks(&all), ["all blocked"]);
        let some = PublicAccessBlockConfiguration::builder().block_public_acls(true).build();
        assert_eq!(blocks(&some)[..2], ["block public ACLs: on", "ignore public ACLs: off"]);
    }

    #[test]
    fn a_lifecycle_rule_lists_its_actions() {
        let r = LifecycleRule::builder()
            .id("archive")
            .status(ExpirationStatus::Enabled)
            .filter(LifecycleRuleFilter::builder().prefix("logs/").build())
            .transitions(
                Transition::builder().days(30).storage_class(TransitionStorageClass::Glacier).build(),
            )
            .expiration(LifecycleExpiration::builder().days(365).build())
            .abort_incomplete_multipart_upload(
                AbortIncompleteMultipartUpload::builder().days_after_initiation(1).build(),
            )
            .build()
            .unwrap();
        assert_eq!(
            rule(&r),
            [
                "archive (enabled, prefix logs/)",
                "  to GLACIER after 30 days",
                "  expires after 365 days",
                "  aborts uploads after 1 day",
            ]
        );
    }
}
