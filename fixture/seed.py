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
print("seeded", ENDPOINT)
