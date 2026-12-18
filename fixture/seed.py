"""Seeds the local mock S3; refuses any other endpoint."""

import gzip
import os

import boto3

ENDPOINT = "http://127.0.0.1:5055"
s3 = boto3.client(
    "s3",
    endpoint_url=ENDPOINT,
    region_name="us-east-1",
    aws_access_key_id="fixture",
    aws_secret_access_key="fixture",
)
s3.create_bucket(Bucket="docs")
s3.create_bucket(Bucket="bulk")
s3.create_bucket(Bucket="empty")


def put(key, body, kind="binary/octet-stream", bucket="docs"):
    s3.put_object(Bucket=bucket, Key=key, Body=body, ContentType=kind, Metadata={"owner": "fixture"})


put("readme.md", "# Seek\n\nA *small* [guide](https://example.com).\n\n- one\n- two\n\n```rust\nfn main() {}\n```\n\n| name | size |\n|------|-----:|\n| a    | 10   |\n")
put("page.html", "<html><body><h1>Hello</h1><p>Some <b>bold</b> text</p><ul><li>x</li></ul></body></html>", "text/html")
put("data.json", '{"name":"seeek","list":[1,2,3],"big":12345678901234567890123}')
put("table.csv", "id,name,city\n1,Ann,Paris\n2,Bob,Rome\n")
put("main.py", "def hello(name):\n    # greet\n    return f'hi {name}' * 2\n")
put("blob.bin", os.urandom(4096))
put("long.log", "".join(f"line {i} of the log\n" for i in range(30000)))
put("app.log.gz", gzip.compress(b"compressed line\n" * 100))
put("empty.txt", b"")
put("reports/2026/january.txt", "january\n")
put("reports/2026/february.txt", "february\n")
put("reports/2025/old.txt", "old\n")
put("reports/", b"")
put("odd/has space & 'quote'.txt", "odd\n")
put("odd/日本語.txt", "wide\n")
put("odd/esc‮name.txt", "bidi\n")
put("evil/../../escape.txt", "evil\n")
put("evil/fine.txt", "fine\n")
put("evil//double.txt", "double\n")
put("large.bin", os.urandom(20 * 1024 * 1024))
s3.create_bucket(Bucket="versions")
s3.put_bucket_versioning(Bucket="versions", VersioningConfiguration={"Status": "Enabled"})
put("kept.txt", "first\n", bucket="versions")
put("kept.txt", "second\n", bucket="versions")
for i in range(2500):
    put(f"item-{i:05}.txt", f"item {i}\n", "text/plain", "bulk")

# Every bucket and object setting Info shows.
KEY = "arn:aws:kms:us-east-1:123456789012:key/fixture"
s3.create_bucket(Bucket="vault", ObjectLockEnabledForBucket=True)
s3.put_object_lock_configuration(
    Bucket="vault",
    ObjectLockConfiguration={
        "ObjectLockEnabled": "Enabled",
        "Rule": {"DefaultRetention": {"Mode": "GOVERNANCE", "Days": 30}},
    },
)
s3.put_bucket_encryption(
    Bucket="vault",
    ServerSideEncryptionConfiguration={
        "Rules": [
            {
                "ApplyServerSideEncryptionByDefault": {"SSEAlgorithm": "aws:kms", "KMSMasterKeyID": KEY},
                "BucketKeyEnabled": True,
            }
        ]
    },
)
s3.put_bucket_lifecycle_configuration(
    Bucket="vault",
    LifecycleConfiguration={
        "Rules": [
            {
                "ID": "archive logs",
                "Status": "Enabled",
                "Filter": {"Prefix": "logs/"},
                "Transitions": [{"Days": 30, "StorageClass": "GLACIER"}],
                "Expiration": {"Days": 365},
            },
            {
                "ID": "tidy",
                "Status": "Disabled",
                "Filter": {"Prefix": ""},
                "NoncurrentVersionExpiration": {"NoncurrentDays": 90},
                "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 7},
            },
        ]
    },
)
s3.put_bucket_policy(
    Bucket="vault",
    Policy='{"Version":"2012-10-17","Statement":['
    '{"Sid":"PublicRead","Effect":"Allow","Principal":"*","Action":"s3:GetObject",'
    '"Resource":"arn:aws:s3:::vault/public/*"},'
    '{"Sid":"KeepBucket","Effect":"Deny","Principal":"*","Action":"s3:DeleteBucket",'
    '"Resource":"arn:aws:s3:::vault"}]}',
)
s3.put_public_access_block(
    Bucket="vault",
    PublicAccessBlockConfiguration={
        "BlockPublicAcls": True,
        "IgnorePublicAcls": True,
        "BlockPublicPolicy": False,
        "RestrictPublicBuckets": False,
    },
)
s3.put_object(
    Bucket="vault",
    Key="tagged.txt",
    Body="tagged\n",
    Tagging="env=prod&team=data",
    ServerSideEncryption="aws:kms",
    SSEKMSKeyId=KEY,
    BucketKeyEnabled=True,
)
s3.put_object(
    Bucket="vault",
    Key="locked.txt",
    Body="locked\n",
    ObjectLockMode="GOVERNANCE",
    ObjectLockRetainUntilDate="2099-01-01T00:00:00Z",
    ObjectLockLegalHoldStatus="ON",
)
s3.put_object(Bucket="vault", Key="cold.txt", Body="cold\n", StorageClass="GLACIER")
s3.put_object(Bucket="vault", Key="thawed.txt", Body="thawed\n", StorageClass="GLACIER")
s3.restore_object(Bucket="vault", Key="thawed.txt", RestoreRequest={"Days": 7})
print("seeded", ENDPOINT)
