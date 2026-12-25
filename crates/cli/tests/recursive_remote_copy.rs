#![cfg(not(windows))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Request {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
}

#[derive(Debug)]
struct Response {
    status: &'static str,
    headers: Vec<(&'static str, String)>,
    body: String,
}

impl Response {
    fn xml(body: String) -> Self {
        Self {
            status: "200 OK",
            headers: Vec::new(),
            body,
        }
    }

    fn empty() -> Self {
        Self {
            status: "200 OK",
            headers: Vec::new(),
            body: String::new(),
        }
    }

    fn head(size: usize) -> Self {
        Self::head_with_etag(size, "destination-etag")
    }

    fn head_with_etag(size: usize, etag: &str) -> Self {
        Self {
            status: "200 OK",
            headers: vec![
                ("content-length", size.to_string()),
                ("etag", format!("\"{etag}\"")),
            ],
            body: String::new(),
        }
    }

    fn access_denied() -> Self {
        Self {
            status: "403 Forbidden",
            headers: Vec::new(),
            body: "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>".to_string(),
        }
    }
}

type Handler = dyn Fn(&Request) -> Response + Send + Sync + 'static;

struct S3Mock {
    endpoint: String,
    requests: Arc<Mutex<Vec<Request>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl S3Mock {
    fn start(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind S3 mock");
        listener
            .set_nonblocking(true)
            .expect("set S3 mock nonblocking");
        let address = listener.local_addr().expect("S3 mock address");
        let endpoint = format!("http://{address}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_thread = Arc::clone(&requests);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_for_thread = Arc::clone(&shutdown);
        let handler: Arc<Handler> = Arc::new(handler);

        let handle = thread::spawn(move || {
            while !shutdown_for_thread.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_nonblocking(false)
                            .expect("set accepted S3 connection blocking");
                        let requests = Arc::clone(&requests_for_thread);
                        let handler = Arc::clone(&handler);
                        thread::spawn(move || {
                            let mut pending = Vec::new();
                            while let Some(request) = read_request(&mut stream, &mut pending) {
                                requests
                                    .lock()
                                    .expect("record S3 request")
                                    .push(request.clone());
                                write_response(&mut stream, handler(&request), &request.method);
                            }
                        });
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("accept S3 request: {error}"),
                }
            }
        });

        Self {
            endpoint,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().expect("read S3 requests").clone()
    }
}

impl Drop for S3Mock {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("S3 mock thread should finish");
        }
    }
}

fn read_request(stream: &mut TcpStream, pending: &mut Vec<u8>) -> Option<Request> {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set S3 request timeout");
    let mut buffer = [0_u8; 8192];
    let header_end = loop {
        if let Some(position) = pending.windows(4).position(|part| part == b"\r\n\r\n") {
            break position + 4;
        }
        let read = match stream.read(&mut buffer) {
            Ok(0) => return None,
            Ok(read) => read,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                return None;
            }
            Err(error) => panic!("read S3 request: {error}"),
        };
        pending.extend_from_slice(&buffer[..read]);
    };
    let header_text =
        String::from_utf8(pending[..header_end].to_vec()).expect("S3 headers should be UTF-8");
    let mut lines = header_text.lines();
    let request_line = lines.next()?;
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next()?.to_string();
    let target = request_parts.next()?.to_string();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string()))
        .collect::<BTreeMap<_, _>>();
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    while pending.len().saturating_sub(header_end) < content_length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        pending.extend_from_slice(&buffer[..read]);
    }
    pending.drain(..header_end + content_length);

    Some(Request {
        method,
        target,
        headers,
    })
}

fn write_response(stream: &mut TcpStream, response: Response, method: &str) {
    let has_content_length = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let has_content_type = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    let mut head = format!("HTTP/1.1 {}\r\nconnection: keep-alive\r\n", response.status);
    if !has_content_type {
        head.push_str("content-type: application/xml\r\n");
    }
    if !has_content_length {
        head.push_str(&format!("content-length: {}\r\n", response.body.len()));
    }
    for (name, value) in response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .expect("write S3 response headers");
    if method != "HEAD" {
        stream
            .write_all(response.body.as_bytes())
            .expect("write S3 response body");
    }
    stream.flush().expect("flush S3 response");
}

#[test]
fn head_error_response_does_not_corrupt_the_next_keep_alive_response() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" {
            Response::access_denied()
        } else {
            Response::empty()
        }
    });
    let mut stream = TcpStream::connect(mock.endpoint.strip_prefix("http://").unwrap()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    stream
        .write_all(b"HEAD /bucket/key HTTP/1.1\r\nhost: localhost\r\n\r\n")
        .unwrap();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    stream
        .write_all(b"GET /bucket/key HTTP/1.1\r\nhost: localhost\r\n\r\n")
        .unwrap();
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    assert_eq!(status, "HTTP/1.1 200 OK\r\n");
}

fn rc_binary() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_rc") {
        return PathBuf::from(path);
    }
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("cli crate parent")
        .parent()
        .expect("workspace root")
        .to_path_buf();
    workspace_root.join("target/debug/rc")
}

fn run_rc(mock: &S3Mock, args: &[&str]) -> Output {
    let config_dir = tempfile::tempdir().expect("create config directory");
    let authority = mock
        .endpoint
        .strip_prefix("http://")
        .expect("mock endpoint has scheme");
    let alias = format!("http://ACCESS_KEY:SECRET_KEY@{authority}");
    let mut command = Command::new(rc_binary());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RC_HOST_") {
            command.env_remove(key);
        }
    }
    command
        .args(args)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_test", alias)
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .output()
        .expect("run rc command")
}

fn run_rc_with_hosts(mock: &S3Mock, hosts: &[(&str, &str)], args: &[&str]) -> Output {
    let config_dir = tempfile::tempdir().expect("create config directory");
    let authority = mock
        .endpoint
        .strip_prefix("http://")
        .expect("mock endpoint has scheme");
    let alias = format!("http://ACCESS_KEY:SECRET_KEY@{authority}");
    let mut command = Command::new(rc_binary());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RC_HOST_") {
            command.env_remove(key);
        }
    }
    command
        .args(args)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("AWS_EC2_METADATA_DISABLED", "true");
    for (name, _) in hosts {
        command.env(format!("RC_HOST_{name}"), &alias);
    }
    command.output().expect("run rc command")
}

fn run_rc_with_stdin(mock: &S3Mock, args: &[&str], input: &[u8]) -> Output {
    let config_dir = tempfile::tempdir().expect("create config directory");
    let authority = mock
        .endpoint
        .strip_prefix("http://")
        .expect("mock endpoint has scheme");
    let alias = format!("http://ACCESS_KEY:SECRET_KEY@{authority}");
    let mut command = Command::new(rc_binary());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RC_HOST_") {
            command.env_remove(key);
        }
    }
    let mut child = command
        .args(args)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_test", alias)
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rc command");
    child
        .stdin
        .take()
        .expect("pipe command stdin")
        .write_all(input)
        .expect("write pipe input");
    child.wait_with_output().expect("wait for rc command")
}

fn list_result(keys: &[String], truncated: bool, next_token: Option<&str>) -> Response {
    let contents = keys
        .iter()
        .map(|key| {
            format!(
                "<Contents><Key>{key}</Key><Size>1</Size><ETag>\"source-etag\"</ETag></Contents>"
            )
        })
        .collect::<String>();
    let next_token = next_token
        .map(|token| format!("<NextContinuationToken>{token}</NextContinuationToken>"))
        .unwrap_or_default();
    Response::xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>source</Name><Prefix>src/</Prefix>{contents}\
         <IsTruncated>{truncated}</IsTruncated>{next_token}</ListBucketResult>"
    ))
}

fn one_object_list() -> Response {
    list_result(&["src/a.txt".to_string()], false, None)
}

fn large_object_list(size: u64) -> Response {
    Response::xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>source</Name><Prefix>src/</Prefix>\
         <Contents><Key>src/large.bin</Key><Size>{size}</Size><ETag>\"source-etag\"</ETag></Contents>\
         <IsTruncated>false</IsTruncated></ListBucketResult>"
    ))
}

fn copy_result() -> Response {
    Response::xml(
        "<CopyObjectResult><ETag>\"destination-etag\"</ETag>\
         <LastModified>2026-07-23T00:00:00Z</LastModified></CopyObjectResult>"
            .to_string(),
    )
}

fn is_list_request(request: &Request) -> bool {
    request.method == "GET"
        && (request.target.starts_with("/source?") || request.target.starts_with("/source/?"))
        && request.target.contains("list-type=2")
}

fn is_copy_request(request: &Request) -> bool {
    request.method == "PUT" && request.headers.contains_key("x-amz-copy-source")
}

fn is_upload_request(request: &Request) -> bool {
    request.method == "PUT"
        && !request.headers.contains_key("x-amz-copy-source")
        && !request.target.contains("uploads")
}

fn object_get_result(body: &str) -> Response {
    Response {
        status: "200 OK",
        headers: vec![
            ("content-length", body.len().to_string()),
            ("etag", "\"source-etag\"".to_string()),
            ("content-type", "text/plain".to_string()),
        ],
        body: body.to_string(),
    }
}

fn missing_object() -> Response {
    Response {
        status: "404 Not Found",
        headers: Vec::new(),
        body: "<Error><Code>NoSuchKey</Code><Message>missing</Message></Error>".to_string(),
    }
}

/// A ListObjects page for an arbitrary bucket, prefix, and ETag.
///
/// `list_result` hardcodes the source bucket, which cannot describe the
/// destination side of a `diff`.
fn bucket_list_result(bucket: &str, prefix: &str, key: &str, size: u64, etag: &str) -> Response {
    Response::xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>{bucket}</Name><Prefix>{prefix}</Prefix>\
         <Contents><Key>{key}</Key><Size>{size}</Size><ETag>&quot;{etag}&quot;</ETag></Contents>\
         <IsTruncated>false</IsTruncated></ListBucketResult>"
    ))
}

fn is_bucket_list_request(request: &Request, bucket: &str) -> bool {
    request.method == "GET"
        && (request.target.starts_with(&format!("/{bucket}?"))
            || request.target.starts_with(&format!("/{bucket}/?")))
        && request.target.contains("list-type=2")
}

/// HeadObject reply carrying the source-identity metadata a client copy records.
fn head_with_identity(size: usize, etag: &str, identity_etag: &str) -> Response {
    Response {
        status: "200 OK",
        headers: vec![
            ("content-length", size.to_string()),
            ("etag", format!("\"{etag}\"")),
            ("x-amz-meta-rc-source-etag", identity_etag.to_string()),
        ],
        body: String::new(),
    }
}

#[test]
fn cross_alias_copy_records_the_source_etag_for_later_incremental_runs() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target.starts_with("/source/a.txt") {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"multipart-etag-1\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--overwrite=true",
            "alpha/source/a.txt",
            "beta/destination/b.txt",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    let upload = requests
        .iter()
        .find(|request| is_upload_request(request))
        .expect("cross-alias copy should upload");
    assert_eq!(
        upload
            .headers
            .get("x-amz-meta-rc-source-etag")
            .map(String::as_str),
        Some("source-etag"),
        "cp must record the source ETag so mirror --compare auto can skip it: {requests:#?}"
    );
}

#[test]
fn cross_alias_move_uploads_then_deletes_the_source() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target.starts_with("/source/a.txt") {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"multipart-etag-1\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "DELETE" && request.target.starts_with("/source/a.txt") {
            return Response {
                status: "204 No Content",
                headers: vec![("content-length", "0".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &["mv", "alpha/source/a.txt", "beta/destination/b.txt"],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    assert!(
        requests.iter().any(|request| {
            request.method == "GET" && request.target.starts_with("/source/a.txt")
        }),
        "cross-alias move should download the source: {requests:#?}"
    );
    assert!(
        requests.iter().any(is_upload_request),
        "cross-alias move should upload to the destination: {requests:#?}"
    );
    assert!(
        requests.iter().all(|request| !is_copy_request(request)),
        "cross-alias move must not use CopyObject: {requests:#?}"
    );
    assert!(
        requests.iter().any(|request| {
            request.method == "DELETE" && request.target.starts_with("/source/a.txt")
        }),
        "a move must delete the source after a successful copy: {requests:#?}"
    );
    let delete = requests
        .iter()
        .find(|request| request.method == "DELETE" && request.target.starts_with("/source/a.txt"))
        .expect("cross-alias move should issue one conditional source delete");
    assert_eq!(
        delete.headers.get("if-match").map(String::as_str),
        Some("source-etag"),
        "move must delete only the source version that was copied: {requests:#?}"
    );
}

#[test]
fn cross_alias_move_keeps_the_source_when_conditional_delete_fails() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target.starts_with("/source/a.txt") {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"multipart-etag-1\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "DELETE" && request.target.starts_with("/source/a.txt") {
            return Response {
                status: "412 Precondition Failed",
                headers: Vec::new(),
                body: "<Error><Code>PreconditionFailed</Code></Error>".to_string(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &["mv", "alpha/source/a.txt", "beta/destination/b.txt"],
    );

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Copied but failed to delete source"),
        "stderr: {stderr}\nrequests: {:?}",
        mock.requests()
    );
    let delete = mock
        .requests()
        .into_iter()
        .find(|request| request.method == "DELETE")
        .expect("move should attempt the conditional delete");
    assert_eq!(
        delete.headers.get("if-match").map(String::as_str),
        Some("source-etag")
    );
}

#[test]
fn cross_alias_move_keeps_the_source_when_the_upload_fails() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target.starts_with("/source/a.txt") {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) {
            return Response::access_denied();
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &["mv", "alpha/source/a.txt", "beta/destination/b.txt"],
    );

    assert!(
        !output.status.success(),
        "a failed upload must not report success: {:#?}",
        mock.requests()
    );
    let requests = mock.requests();
    assert!(
        requests.iter().any(|request| {
            request.method == "GET" && request.target.starts_with("/source/a.txt")
        }),
        "the move should have taken the cross-alias download path: {requests:#?}"
    );
    assert!(
        requests.iter().all(|request| request.method != "DELETE"),
        "a failed cross-alias move must never delete the source: {requests:#?}"
    );
}

/// The migration path this change exists for: a first pass with `cp --recursive`
/// across aliases, then incremental `mirror --compare auto`. The second command
/// must recognize what the first wrote, or the whole tree is copied twice.
#[test]
fn mirror_auto_compare_skips_objects_a_cross_alias_copy_already_migrated() {
    let recorded_identity: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mock = {
        let recorded_identity = Arc::clone(&recorded_identity);
        S3Mock::start(move |request| {
            if is_bucket_list_request(request, "source") {
                return bucket_list_result("source", "src/", "src/a.txt", 5, "source-etag");
            }
            if is_bucket_list_request(request, "destination") {
                // The destination computed its own ETag during the upload.
                return bucket_list_result(
                    "destination",
                    "dst/",
                    "dst/a.txt",
                    5,
                    "multipart-etag-1",
                );
            }
            if request.method == "HEAD" && request.target.starts_with("/source/src/a.txt") {
                return Response::head_with_etag(5, "source-etag");
            }
            if request.method == "GET" && request.target.starts_with("/source/src/a.txt") {
                return object_get_result("hello");
            }
            if is_upload_request(request) && request.target.starts_with("/destination/dst/a.txt") {
                *recorded_identity.lock().expect("record identity") =
                    request.headers.get("x-amz-meta-rc-source-etag").cloned();
                return Response {
                    status: "200 OK",
                    headers: vec![("etag", "\"multipart-etag-1\"".to_string())],
                    body: String::new(),
                };
            }
            if request.method == "HEAD" && request.target.starts_with("/destination/dst/a.txt") {
                // Serve back whatever the upload persisted, as a real backend would.
                return match recorded_identity.lock().expect("read identity").as_deref() {
                    Some(identity) => head_with_identity(5, "multipart-etag-1", identity),
                    None => Response::head_with_etag(5, "multipart-etag-1"),
                };
            }
            if request.method == "HEAD" && request.target.starts_with("/destination/") {
                return missing_object();
            }
            Response {
                status: "500 Internal Server Error",
                headers: Vec::new(),
                body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
            }
        })
    };

    let copy = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--recursive",
            "--overwrite=true",
            "--concurrency",
            "1",
            "alpha/source/src/",
            "beta/destination/dst/",
        ],
    );
    assert!(
        copy.status.success(),
        "cross-alias copy failed\nstdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&copy.stdout),
        String::from_utf8_lossy(&copy.stderr),
        mock.requests()
    );
    assert_eq!(
        recorded_identity
            .lock()
            .expect("identity recorded")
            .as_deref(),
        Some("source-etag"),
        "the copy must persist the source ETag: {:#?}",
        mock.requests()
    );

    let mirror = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "--json",
            "mirror",
            "alpha/source/src/",
            "beta/destination/dst/",
            "--overwrite",
            "--dry-run",
            "--compare",
            "auto",
        ],
    );
    assert!(
        mirror.status.success(),
        "mirror failed\nstdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&mirror.stdout),
        String::from_utf8_lossy(&mirror.stderr),
        mock.requests()
    );
    let payload: serde_json::Value =
        serde_json::from_slice(&mirror.stdout).expect("mirror JSON output");
    assert_eq!(
        payload["copied"], 0,
        "mirror must not recopy what cp already migrated: {payload}"
    );
    assert_eq!(payload["skipped"], 1, "{payload}");
}

#[test]
fn diff_auto_compare_treats_a_recorded_source_identity_as_same() {
    let mock = S3Mock::start(|request| {
        if is_bucket_list_request(request, "source") {
            return bucket_list_result("source", "src/", "src/a.txt", 1, "source-etag");
        }
        if is_bucket_list_request(request, "destination") {
            return bucket_list_result("destination", "dst/", "dst/a.txt", 1, "multipart-etag-1");
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/dst/a.txt") {
            return head_with_identity(1, "multipart-etag-1", "source-etag");
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "diff",
            "--recursive",
            "alpha/source/src/",
            "beta/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "auto compare should report no differences\nstdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("1 same, 0 different"),
        "expected one matching object: {stdout}"
    );
    assert!(
        mock.requests()
            .iter()
            .any(|request| request.method == "HEAD"),
        "auto compare must HeadObject to read the recorded identity: {:#?}",
        mock.requests()
    );
}

#[test]
fn diff_etag_compare_ignores_the_recorded_identity_without_head() {
    let mock = S3Mock::start(|request| {
        if is_bucket_list_request(request, "source") {
            return bucket_list_result("source", "src/", "src/a.txt", 1, "source-etag");
        }
        if is_bucket_list_request(request, "destination") {
            return bucket_list_result("destination", "dst/", "dst/a.txt", 1, "multipart-etag-1");
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "diff",
            "--recursive",
            "--compare",
            "etag",
            "alpha/source/src/",
            "beta/destination/dst/",
        ],
    );

    assert!(
        !output.status.success(),
        "etag compare should still report a difference: {:#?}",
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("0 same, 1 different"),
        "expected one differing object: {stdout}"
    );
    assert!(
        mock.requests()
            .iter()
            .all(|request| request.method != "HEAD"),
        "etag compare must not spend HeadObject requests: {:#?}",
        mock.requests()
    );
}

/// Serve `objects` from bucket `source`, honoring the requested list prefix the
/// way S3 does: as a plain string prefix, with no notion of a directory.
fn prefix_aware_mock(objects: &'static [(&'static str, &'static str)]) -> S3Mock {
    S3Mock::start(move |request| {
        if is_list_request(request) {
            let prefix = requested_prefix(request);
            let limit = if request.target.contains("max-keys=1&")
                || request.target.ends_with("max-keys=1")
            {
                1
            } else {
                objects.len()
            };
            let contents = objects
                .iter()
                .filter(|(key, _)| key.starts_with(&prefix))
                .take(limit)
                .map(|(key, body)| {
                    format!(
                        "<Contents><Key>{key}</Key><Size>{}</Size>\
                         <ETag>&quot;{body}&quot;</ETag></Contents>",
                        body.len()
                    )
                })
                .collect::<String>();
            return Response::xml(format!(
                "<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
                 <Name>source</Name><Prefix>{prefix}</Prefix>{contents}\
                 <IsTruncated>false</IsTruncated></ListBucketResult>"
            ));
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return Response::head(1);
        }
        let path = request.target.split('?').next().unwrap_or_default();
        let object = path
            .strip_prefix("/source/")
            .and_then(|key| objects.iter().find(|(candidate, _)| *candidate == key));
        match (request.method.as_str(), object) {
            ("HEAD", Some((_, body))) => Response::head_with_etag(body.len(), body),
            ("GET", Some((_, body))) => Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", body.len().to_string()),
                    ("etag", format!("\"{body}\"")),
                ],
                body: body.to_string(),
            },
            ("DELETE", Some(_)) => Response {
                status: "204 No Content",
                headers: vec![("content-length", "0".to_string())],
                body: String::new(),
            },
            _ => missing_object(),
        }
    })
}

fn requested_prefix(request: &Request) -> String {
    request
        .target
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| pair.strip_prefix("prefix="))
        .unwrap_or_default()
        .replace("%2F", "/")
}

/// Object paths for one HTTP method, without the SDK's query parameters.
fn request_paths(mock: &S3Mock, selected: impl Fn(&Request) -> bool) -> Vec<String> {
    let mut paths = mock
        .requests()
        .iter()
        .filter(|request| selected(request))
        .map(|request| {
            request
                .target
                .split('?')
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

/// `logsa.txt` and `logs/a.txt` both used to map to `a.txt`, so one overwrote
/// the other and then both sources were deleted.
const SIBLING_PREFIX_OBJECTS: &[(&str, &str)] = &[
    ("logs-old/keep.txt", "sibling-directory"),
    ("logs/a.txt", "inside"),
    ("logsa.txt", "sibling-file"),
];

#[test]
fn recursive_move_without_trailing_slash_leaves_sibling_prefixes_alone() {
    for source in ["test/source/logs", "test/source/logs/"] {
        let mock = prefix_aware_mock(SIBLING_PREFIX_OBJECTS);
        let output = run_rc(
            &mock,
            &["mv", "--recursive", source, "test/destination/archive"],
        );

        assert!(
            output.status.success(),
            "{source}\nstdout: {}\nstderr: {}\nrequests: {:#?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
            mock.requests()
        );
        assert_eq!(
            request_paths(&mock, is_copy_request),
            ["/destination/archive/a.txt"],
            "{source}"
        );
        assert_eq!(
            request_paths(&mock, |request| request.method == "DELETE"),
            ["/source/logs/a.txt"],
            "{source}: only objects inside the prefix may be deleted"
        );
    }
}

#[test]
fn recursive_move_to_local_leaves_sibling_prefixes_alone() {
    for source in ["test/source/logs", "test/source/logs/"] {
        let mock = prefix_aware_mock(SIBLING_PREFIX_OBJECTS);
        let target = tempfile::tempdir().expect("create download directory");
        let target_path = target.path().to_str().expect("UTF-8 download path");
        let output = run_rc(&mock, &["mv", "--recursive", source, target_path]);

        assert!(
            output.status.success(),
            "{source}\nstdout: {}\nstderr: {}\nrequests: {:#?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
            mock.requests()
        );
        assert_eq!(
            std::fs::read_to_string(target.path().join("a.txt")).expect("read moved object"),
            "inside",
            "{source}"
        );
        assert_eq!(
            std::fs::read_dir(target.path())
                .expect("list download directory")
                .count(),
            1,
            "{source}: sibling objects must not be downloaded"
        );
        assert_eq!(
            request_paths(&mock, |request| request.method == "DELETE"),
            ["/source/logs/a.txt"],
            "{source}: only objects inside the prefix may be deleted"
        );
    }
}

/// S3 allows empty key segments, so `logs//a.txt` is a different object from
/// `logs/a.txt` and must not be written over it.
#[test]
fn recursive_move_keeps_empty_key_segments_distinct() {
    let mock = prefix_aware_mock(&[("logs//a.txt", "double"), ("logs/a.txt", "single")]);
    let output = run_rc(
        &mock,
        &[
            "mv",
            "--recursive",
            "test/source/logs/",
            "test/destination/archive/",
        ],
    );

    assert!(
        output.status.success(),
        "stderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    assert_eq!(
        request_paths(&mock, is_copy_request),
        ["/destination/archive//a.txt", "/destination/archive/a.txt"]
    );
}

#[test]
fn recursive_move_of_a_single_object_fails_without_mutation() {
    let target = tempfile::tempdir().expect("create download directory");
    let target_path = target.path().to_str().expect("UTF-8 download path");
    for destination in ["test/destination/archive/", target_path] {
        let mock = prefix_aware_mock(&[("report.json", "report")]);
        let output = run_rc(
            &mock,
            &["mv", "--recursive", "test/source/report.json", destination],
        );

        assert_eq!(output.status.code(), Some(2), "{destination}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("without --recursive"),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            mock.requests()
                .iter()
                .all(|request| request.method != "PUT" && request.method != "DELETE"),
            "{destination}: {:#?}",
            mock.requests()
        );
    }
}

/// `datax.txt` used to replace `data/x.txt` in the comparison because both were
/// reduced to `x.txt`, so differing trees were reported as identical.
#[test]
fn recursive_diff_without_trailing_slash_ignores_sibling_prefixes() {
    let mock = prefix_aware_mock(&[
        ("one/data/x.txt", "aaa"),
        ("one/datax.txt", "same"),
        ("two/data/x.txt", "bbb"),
        ("two/datax.txt", "same"),
    ]);
    let output = run_rc(
        &mock,
        &[
            "diff",
            "--recursive",
            "test/source/one/data",
            "test/source/two/data",
        ],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "stdout: {stdout}");
    assert!(
        stdout.contains("0 same, 1 different, 0 only in first, 0 only in second"),
        "stdout: {stdout}"
    );
}

#[test]
fn diff_of_single_objects_ignores_longer_sibling_keys() {
    let mock = prefix_aware_mock(&[
        ("one/report.json", "same"),
        ("one/report.json.bak", "old"),
        ("two/report.json", "same"),
    ]);
    let output = run_rc(
        &mock,
        &[
            "diff",
            "test/source/one/report.json",
            "test/source/two/report.json",
        ],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("1 same, 0 different, 0 only in first, 0 only in second"),
        "stdout: {stdout}"
    );
}

#[test]
fn single_copy_and_pipe_send_supported_storage_classes() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            return Response::head_with_etag(7, "source-etag");
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target == "/destination/b.txt" {
            return Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", "7".to_string()),
                    ("etag", "\"destination-etag\"".to_string()),
                    ("x-amz-storage-class", "REDUCED_REDUNDANCY".to_string()),
                ],
                body: String::new(),
            };
        }
        if request.method == "PUT" && request.target.starts_with("/destination/pipe.txt") {
            return Response::empty();
        }
        if request.method == "PUT" && request.target.starts_with("/destination/upload.txt") {
            return Response::empty();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let copy = run_rc(
        &mock,
        &[
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--storage-class",
            "REDUCED_REDUNDANCY",
        ],
    );
    assert!(
        copy.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&copy.stdout),
        String::from_utf8_lossy(&copy.stderr)
    );

    let pipe = run_rc_with_stdin(
        &mock,
        &[
            "pipe",
            "test/destination/pipe.txt",
            "--storage-class",
            "STANDARD",
        ],
        b"payload",
    );
    assert!(
        pipe.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&pipe.stdout),
        String::from_utf8_lossy(&pipe.stderr),
        mock.requests()
    );

    let source_dir = tempfile::tempdir().expect("create upload source directory");
    let source = source_dir.path().join("upload.txt");
    std::fs::write(&source, b"payload").expect("write upload source");
    let upload = run_rc(
        &mock,
        &[
            "cp",
            source.to_str().expect("source path is valid UTF-8"),
            "test/destination/upload.txt",
            "--storage-class",
            "STANDARD",
        ],
    );
    assert!(
        upload.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&upload.stdout),
        String::from_utf8_lossy(&upload.stderr),
        mock.requests()
    );

    let requests = mock.requests();
    let copy_request = requests
        .iter()
        .find(|request| is_copy_request(request))
        .expect("copy request");
    assert_eq!(
        copy_request.headers.get("x-amz-storage-class"),
        Some(&"REDUCED_REDUNDANCY".to_string())
    );
    let pipe_request = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target.starts_with("/destination/pipe.txt")
        })
        .expect("pipe put request");
    assert_eq!(
        pipe_request.headers.get("x-amz-storage-class"),
        Some(&"STANDARD".to_string())
    );
    let upload_request = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target.starts_with("/destination/upload.txt")
        })
        .expect("local upload put request");
    assert_eq!(
        upload_request.headers.get("x-amz-storage-class"),
        Some(&"STANDARD".to_string())
    );
}

#[test]
fn transfer_fidelity_options_reach_copy_upload_and_pipe_requests() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            return Response::head_with_etag(7, "source-etag");
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target == "/destination/preserved.txt" {
            return Response::head_with_etag(7, "destination-etag");
        }
        if request.method == "HEAD" && request.target == "/destination/upload.txt" {
            return Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", "7".to_string()),
                    ("etag", "\"destination-etag\"".to_string()),
                    (
                        "x-amz-checksum-sha256",
                        "I59Z7VXnN8dxR89VrQwbAwttfudIp0JpUvm4UtWpNeU=".to_string(),
                    ),
                ],
                body: String::new(),
            };
        }
        if request.method == "PUT"
            && (request.target.starts_with("/destination/upload.txt")
                || request.target.starts_with("/destination/pipe.txt"))
        {
            return Response::empty();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let copy = run_rc(
        &mock,
        &[
            "cp",
            "test/source/a.txt",
            "test/destination/preserved.txt",
            "--preserve",
            "--retention-mode",
            "GOVERNANCE",
            "--retain-until",
            "2099-01-02T03:04:05Z",
            "--legal-hold",
            "ON",
        ],
    );
    assert!(
        copy.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&copy.stdout),
        String::from_utf8_lossy(&copy.stderr),
        mock.requests()
    );

    let source_dir = tempfile::tempdir().expect("create upload source directory");
    let source = source_dir.path().join("upload.txt");
    std::fs::write(&source, b"payload").expect("write upload source");
    let upload = run_rc(
        &mock,
        &[
            "cp",
            source.to_str().expect("source path is valid UTF-8"),
            "test/destination/upload.txt",
            "--cache-control",
            "max-age=3600",
            "--content-language",
            "en-US",
            "--expires",
            "2099-01-02T03:04:05Z",
            "--metadata",
            "owner=analytics",
            "--tags",
            "env=prod",
            "--checksum",
            "sha256",
            "--retention-mode",
            "GOVERNANCE",
            "--retain-until",
            "2099-01-02T03:04:05Z",
            "--legal-hold",
            "ON",
        ],
    );
    assert!(
        upload.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&upload.stdout),
        String::from_utf8_lossy(&upload.stderr),
        mock.requests()
    );

    let pipe = run_rc_with_stdin(
        &mock,
        &[
            "pipe",
            "test/destination/pipe.txt",
            "--cache-control",
            "no-cache",
            "--metadata",
            "source=stdin",
            "--tags",
            "stream=true",
        ],
        b"payload",
    );
    assert!(
        pipe.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&pipe.stdout),
        String::from_utf8_lossy(&pipe.stderr),
        mock.requests()
    );

    let requests = mock.requests();
    let copy_request = requests
        .iter()
        .find(|request| is_copy_request(request))
        .expect("copy request");
    assert_eq!(
        copy_request.headers.get("x-amz-metadata-directive"),
        Some(&"COPY".to_string())
    );
    assert_eq!(
        copy_request.headers.get("x-amz-object-lock-mode"),
        Some(&"GOVERNANCE".to_string())
    );
    assert_eq!(
        copy_request.headers.get("x-amz-object-lock-legal-hold"),
        Some(&"ON".to_string())
    );

    let upload_request = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target.starts_with("/destination/upload.txt")
        })
        .expect("upload request");
    assert_eq!(
        upload_request.headers.get("cache-control"),
        Some(&"max-age=3600".to_string())
    );
    assert_eq!(
        upload_request.headers.get("content-language"),
        Some(&"en-US".to_string())
    );
    assert_eq!(
        upload_request.headers.get("x-amz-meta-owner"),
        Some(&"analytics".to_string())
    );
    assert_eq!(
        upload_request.headers.get("x-amz-tagging"),
        Some(&"env=prod".to_string())
    );
    assert_eq!(
        upload_request.headers.get("x-amz-sdk-checksum-algorithm"),
        Some(&"SHA256".to_string())
    );
    assert_eq!(
        upload_request.headers.get("x-amz-object-lock-mode"),
        Some(&"GOVERNANCE".to_string())
    );
    assert_eq!(
        upload_request.headers.get("x-amz-object-lock-legal-hold"),
        Some(&"ON".to_string())
    );

    let pipe_request = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target.starts_with("/destination/pipe.txt")
        })
        .expect("pipe request");
    assert_eq!(
        pipe_request.headers.get("cache-control"),
        Some(&"no-cache".to_string())
    );
    assert_eq!(
        pipe_request.headers.get("x-amz-meta-source"),
        Some(&"stdin".to_string())
    );
    assert_eq!(
        pipe_request.headers.get("x-amz-tagging"),
        Some(&"stream=true".to_string())
    );
}

#[test]
fn fidelity_preflight_returns_stable_exit_codes_and_redacts_dry_run_secrets() {
    let mock = S3Mock::start(|_| Response {
        status: "500 Internal Server Error",
        headers: Vec::new(),
        body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
    });

    for args in [
        vec![
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--metadata-directive",
            "replace",
        ],
        vec![
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--checksum",
            "sha256",
        ],
        vec![
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--tagging-directive",
            "copy",
        ],
    ] {
        let output = run_rc(&mock, &args);
        assert_eq!(
            output.status.code(),
            Some(7),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let source_dir = tempfile::tempdir().expect("create local source directory");
    let source = source_dir.path().join("source.txt");
    std::fs::write(&source, b"payload").expect("write local source");
    let invalid_direction = run_rc(
        &mock,
        &[
            "cp",
            source.to_str().expect("source path is valid UTF-8"),
            "test/destination/b.txt",
            "--preserve",
        ],
    );
    assert_eq!(invalid_direction.status.code(), Some(2));

    let secret_path = "/definitely/missing/secret-transfer-key";
    let dry_run = run_rc(
        &mock,
        &[
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--preserve",
            "--enc-c-source-key-file",
            secret_path,
            "--enc-c-destination-key-file",
            secret_path,
            "--dry-run",
        ],
    );
    assert!(
        dry_run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&dry_run.stdout),
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&dry_run.stdout),
        String::from_utf8_lossy(&dry_run.stderr)
    );
    assert!(combined.contains("metadata=copy"));
    assert!(combined.contains("encryption=sse-c"));
    assert!(!combined.contains(secret_path));
    assert!(
        mock.requests().is_empty(),
        "preflight and dry-run paths must not contact S3"
    );
}

#[test]
fn checksum_verification_mismatch_returns_conflict_exit_code() {
    let mock = S3Mock::start(|request| {
        if request.method == "PUT" && request.target.starts_with("/destination/checksum.txt") {
            return Response::empty();
        }
        if request.method == "HEAD" && request.target == "/destination/checksum.txt" {
            return Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", "7".to_string()),
                    ("etag", "\"destination-etag\"".to_string()),
                    (
                        "x-amz-checksum-sha256",
                        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string(),
                    ),
                ],
                body: String::new(),
            };
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });
    let source_dir = tempfile::tempdir().expect("create checksum source directory");
    let source = source_dir.path().join("checksum.txt");
    std::fs::write(&source, b"payload").expect("write checksum source");

    let output = run_rc(
        &mock,
        &[
            "cp",
            source.to_str().expect("source path is valid UTF-8"),
            "test/destination/checksum.txt",
            "--checksum",
            "sha256",
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(6),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .to_ascii_lowercase()
            .contains("checksum")
    );
}

#[test]
fn storage_class_dry_run_reports_policy_without_copy_mutation() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            return Response::head_with_etag(7, "source-etag");
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "test/source/a.txt",
            "test/destination/b.txt",
            "--storage-class",
            "STANDARD",
            "--dry-run",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("[policy:storage-class=STANDARD]"));
    assert!(
        mock.requests()
            .iter()
            .all(|request| !is_copy_request(request))
    );
}

#[test]
fn recursive_same_alias_copy_paginates_and_emits_deterministic_plan() {
    let first_page = (0..1_000)
        .rev()
        .map(|index| format!("src/item-{index:04}.txt"))
        .collect::<Vec<_>>();
    let mock = S3Mock::start(move |request| {
        if is_list_request(request) {
            if request.target.contains("continuation-token=page-2") {
                return list_result(&["src/item-1000.txt".to_string()], false, None);
            }
            return list_result(&first_page, true, Some("page-2"));
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/dst/") {
            return Response::head(1);
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--dry-run",
            "--concurrency",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    let list_requests = requests
        .iter()
        .filter(|request| is_list_request(request))
        .collect::<Vec<_>>();
    assert_eq!(list_requests.len(), 2);
    assert!(
        list_requests[1]
            .target
            .contains("continuation-token=page-2")
    );

    let copies = requests
        .iter()
        .filter(|request| is_copy_request(request))
        .collect::<Vec<_>>();
    assert!(copies.is_empty(), "dry-run pagination must not mutate");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let planned = stdout
        .lines()
        .filter(|line| line.starts_with("Would copy:"))
        .collect::<Vec<_>>();
    assert_eq!(planned.len(), 1_001);
    for (index, line) in planned.iter().enumerate() {
        assert_eq!(
            *line,
            format!(
                "Would copy: test/source/src/item-{index:04}.txt -> test/destination/dst/item-{index:04}.txt"
            )
        );
    }
}

#[test]
fn recursive_skip_existing_starts_copying_before_listing_or_comparison_finishes() {
    let copied = Arc::new(AtomicBool::new(false));
    let copy_started = Arc::clone(&copied);
    let completed = Arc::new(Mutex::new(BTreeMap::new()));
    let mock = S3Mock::start(move |request| {
        if is_list_request(request) {
            if request.target.contains("continuation-token=page-2") {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !copy_started.load(Ordering::Acquire) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(2));
                }
                if !copy_started.load(Ordering::Acquire) {
                    return Response::access_denied();
                }
                return list_result(&["src/z.txt".into()], false, None);
            }
            return list_result(
                &(0..10)
                    .map(|i| format!("src/item-{i:02}.txt"))
                    .collect::<Vec<_>>(),
                true,
                Some("page-2"),
            );
        }
        if is_copy_request(request) {
            copy_started.store(true, Ordering::Release);
            completed
                .lock()
                .unwrap()
                .insert(request.target.split('?').next().unwrap().to_string(), true);
            return copy_result();
        }
        if request.method == "HEAD" {
            if !copy_started.load(Ordering::Acquire) && request.target.contains("item-02") {
                return Response::access_denied();
            }
            return if completed.lock().unwrap().contains_key(&request.target) {
                Response::head(1)
            } else {
                missing_object()
            };
        }
        Response::access_denied()
    });
    let output = run_rc(
        &mock,
        &[
            "cp",
            "-r",
            "--skip-existing",
            "--concurrency",
            "2",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );
    assert!(
        copied.load(Ordering::Acquire),
        "no copy before the last listing page: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| is_copy_request(request))
            .count(),
        11
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("11 succeeded"));
}

#[test]
fn recursive_copy_applies_backpressure_to_listing_pages() {
    let started = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let start_copy = Arc::clone(&started);
    let release_copy = Arc::clone(&release);
    let mock = Arc::new(S3Mock::start(move |request| {
        if is_list_request(request) {
            let page: usize = request
                .target
                .split("continuation-token=")
                .nth(1)
                .and_then(|value| value.split('&').next())
                .map(|value| value.parse().unwrap())
                .unwrap_or(0);
            let next = (page + 1).to_string();
            return list_result(
                &[format!("src/item-{page:02}.txt")],
                page < 39,
                (page < 39).then_some(next.as_str()),
            );
        }
        if is_copy_request(request) {
            start_copy.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !release_copy.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            return copy_result();
        }
        if request.method == "HEAD" {
            return Response::head(1);
        }
        Response::access_denied()
    }));
    let running = Arc::clone(&mock);
    let command = thread::spawn(move || {
        run_rc(
            &running,
            &[
                "cp",
                "-r",
                "--concurrency",
                "2",
                "test/source/src/",
                "test/destination/dst/",
            ],
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !started.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    thread::sleep(Duration::from_millis(100));
    let listed_before_release = mock
        .requests()
        .iter()
        .filter(|request| is_list_request(request))
        .count();
    release.store(true, Ordering::Release);
    let output = command.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(started.load(Ordering::Acquire));
    assert!(
        listed_before_release <= 3,
        "producer fetched {listed_before_release} pages while one copy was blocked"
    );
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| is_copy_request(request))
            .count(),
        40
    );
}

#[test]
fn late_listing_errors_keep_completed_copies_and_fail_the_command() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return if request.target.contains("continuation-token=") {
                Response::access_denied()
            } else {
                list_result(&["src/a.txt".into()], true, Some("next"))
            };
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" {
            return Response::head(1);
        }
        Response::access_denied()
    });
    let output = run_rc(
        &mock,
        &["cp", "-r", "test/source/src/", "test/destination/dst/"],
    );
    assert_eq!(
        output.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 succeeded"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Earlier transfers are retained"));
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| is_copy_request(request))
            .count(),
        1
    );
}

#[test]
fn recursive_download_filters_and_writes_files_before_the_last_listing_page() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_path_buf();
    let first_download = root.join("a.csv");
    let mock = S3Mock::start(move |request| {
        if is_list_request(request) {
            if request.target.contains("continuation-token=") {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !first_download.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(2));
                }
                if !first_download.exists() {
                    return Response::access_denied();
                }
                return list_result(&["src/z.csv".into()], false, None);
            }
            return list_result(
                &["src/a.csv".into(), "src/private.txt".into()],
                true,
                Some("next"),
            );
        }
        if request.method == "GET" && request.target.contains(".csv") {
            return object_get_result("x");
        }
        Response::access_denied()
    });
    let target = format!("{}/", directory.path().display());
    let output = run_rc(
        &mock,
        &[
            "cp",
            "-r",
            "--include",
            "*.csv",
            "test/source/src/",
            &target,
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for name in ["a.csv", "z.csv"] {
        assert_eq!(std::fs::read(directory.path().join(name)).unwrap(), b"x");
    }
    assert!(!directory.path().join("private.txt").exists());
    assert!(String::from_utf8_lossy(&output.stdout).contains("2 planned, 1 skipped, 2 succeeded"));
}

#[test]
fn streamed_listing_rejects_empty_page_token_cycles_and_cross_page_collisions() {
    for collision in [false, true] {
        let mock = S3Mock::start(move |request| {
            if is_list_request(request) {
                if collision {
                    return if request.target.contains("continuation-token=") {
                        list_result(&["src/a/b.txt".into()], false, None)
                    } else {
                        list_result(&["src/a//b.txt".into()], true, Some("next"))
                    };
                }
                let next = if request.target.contains("continuation-token=a") {
                    "b"
                } else {
                    "a"
                };
                return list_result(&[], true, Some(next));
            }
            if is_copy_request(request) {
                return copy_result();
            }
            if request.method == "HEAD" {
                return Response::head(1);
            }
            Response::access_denied()
        });
        let output = run_rc(
            &mock,
            &["cp", "-r", "test/source/src/", "test/destination/dst/"],
        );
        assert_eq!(
            output.status.code(),
            Some(6),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            mock.requests()
                .iter()
                .filter(|request| is_list_request(request))
                .count()
                <= 4
        );
        assert_eq!(
            mock.requests()
                .iter()
                .filter(|request| is_copy_request(request))
                .count(),
            usize::from(collision)
        );
    }
}

#[test]
fn overlapping_same_bucket_prefix_is_conflict_before_any_copy() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return one_object_list();
        }
        Response::empty()
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "test/archive/src/",
            "test/archive/src/backup/",
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(6),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !mock.requests().iter().any(is_copy_request),
        "overlap validation must happen before mutation"
    );
}

#[test]
fn overwrite_false_reports_existing_destination_as_skipped() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return one_object_list();
        }
        if request.method == "HEAD" && request.target == "/destination/dst/a.txt" {
            return Response::head(1);
        }
        if is_copy_request(request) {
            return copy_result();
        }
        Response::empty()
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--overwrite=false",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    assert!(
        !mock.requests().iter().any(is_copy_request),
        "an existing destination must not be overwritten"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .to_ascii_lowercase()
            .contains("skipped"),
        "skip-existing must be explicit in output"
    );
}

#[test]
fn recursive_copy_access_denial_uses_auth_exit_code_without_mutation() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return Response::access_denied();
        }
        Response::empty()
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!mock.requests().iter().any(is_copy_request));
}

#[test]
fn recursive_copy_empty_prefix_is_explicit_and_deterministic() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return list_result(&[], false, None);
        }
        Response::empty()
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Summary: 0 planned, 0 skipped, 0 succeeded, 0 failed, 0 cancelled, 0 B transferred"
    );
    assert!(!mock.requests().iter().any(is_copy_request));
}

#[test]
fn recursive_copy_dry_run_maps_objects_without_mutation() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return list_result(
                &["src/b.txt".to_string(), "src/sub/a.txt".to_string()],
                false,
                None,
            );
        }
        Response::empty()
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--dry-run",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("test/source/src/b.txt -> test/destination/dst/b.txt"));
    assert!(stdout.contains("test/source/src/sub/a.txt -> test/destination/dst/sub/a.txt"));
    assert!(
        mock.requests()
            .iter()
            .all(|request| !is_copy_request(request) && request.method != "DELETE"),
        "dry run must not mutate the destination"
    );
}

#[test]
fn recursive_copy_executes_the_planned_server_side_copy() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return one_object_list();
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target == "/destination/dst/a.txt" {
            return Response::head(1);
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--concurrency",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    let copies = requests
        .iter()
        .filter(|request| is_copy_request(request))
        .collect::<Vec<_>>();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].target, "/destination/dst/a.txt?x-id=CopyObject");
    assert_eq!(
        copies[0].headers.get("x-amz-copy-source"),
        Some(&"source/src/a.txt".to_string())
    );
    assert_eq!(
        copies[0].headers.get("x-amz-copy-source-if-match"),
        Some(&"\"source-etag\"".to_string())
    );
}

#[test]
fn recursive_copy_continue_on_error_retains_successful_results() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return list_result(
                &["src/a.txt".to_string(), "src/b.txt".to_string()],
                false,
                None,
            );
        }
        if is_copy_request(request) && request.target.contains("/a.txt") {
            return Response::access_denied();
        }
        if is_copy_request(request) {
            return copy_result();
        }
        if request.method == "HEAD" && request.target == "/destination/dst/b.txt" {
            return Response::head(1);
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--continue-on-error",
            "--retry-attempts",
            "1",
            "--concurrency",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("test/source/src/b.txt -> test/destination/dst/b.txt"));
    assert!(stdout.contains("1 succeeded"));
    assert!(stdout.contains("1 failed"));
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| is_copy_request(request))
            .count(),
        2
    );
}

#[test]
fn recursive_copy_sigint_drains_started_copy_and_returns_130() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return list_result(
                &["src/a.txt".to_string(), "src/b.txt".to_string()],
                false,
                None,
            );
        }
        if is_copy_request(request) {
            thread::sleep(Duration::from_millis(250));
            return copy_result();
        }
        if request.method == "HEAD" && request.target == "/destination/dst/a.txt" {
            return Response::head(1);
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });
    let config_dir = tempfile::tempdir().expect("create config directory");
    let authority = mock
        .endpoint
        .strip_prefix("http://")
        .expect("mock endpoint has scheme");
    let alias = format!("http://ACCESS_KEY:SECRET_KEY@{authority}");
    let mut command = Command::new(rc_binary());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RC_HOST_") {
            command.env_remove(key);
        }
    }
    let child = command
        .args([
            "cp",
            "--recursive",
            "--concurrency",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_test", alias)
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rc command");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !mock.requests().iter().any(is_copy_request) {
        assert!(
            Instant::now() < deadline,
            "copy request did not start: {:#?}",
            mock.requests()
        );
        thread::sleep(Duration::from_millis(5));
    }
    let signal_status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send SIGINT");
    assert!(signal_status.success());

    let output = child
        .wait_with_output()
        .expect("wait for interrupted command");
    assert_eq!(
        output.status.code(),
        Some(130),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("test/source/src/a.txt -> test/destination/dst/a.txt"));
    assert!(stdout.contains("1 succeeded"));
    assert!(stdout.contains("1 cancelled"));
    let copies = mock
        .requests()
        .into_iter()
        .filter(is_copy_request)
        .collect::<Vec<_>>();
    assert_eq!(copies.len(), 1, "SIGINT must stop scheduling new copies");
    assert!(copies[0].target.contains("/a.txt"));
}

#[test]
fn multipart_copy_honors_the_cli_and_environment_part_limit() {
    const SIZE: u64 = 5 * 1024 * 1024 * 1024 + 1;
    for use_env in [false, true] {
        let mock = S3Mock::start(|request| {
            if request.method == "HEAD" {
                return Response::head_with_etag(SIZE as usize, "source-etag");
            }
            if request.method == "POST" && request.target.contains("uploads") {
                return Response::xml("<InitiateMultipartUploadResult><UploadId>limited-upload</UploadId></InitiateMultipartUploadResult>".into());
            }
            if request.method == "PUT" && request.target.contains("uploadId=limited-upload") {
                return Response::xml(
                    "<CopyPartResult><ETag>\"part-etag\"</ETag></CopyPartResult>".into(),
                );
            }
            if request.method == "POST" && request.target.contains("uploadId=limited-upload") {
                return Response::xml("<CompleteMultipartUploadResult><ETag>\"copy-etag\"</ETag></CompleteMultipartUploadResult>".into());
            }
            Response::access_denied()
        });
        let config = tempfile::tempdir().expect("config directory");
        let authority = mock.endpoint.strip_prefix("http://").expect("mock URL");
        let mut command = Command::new(rc_binary());
        command
            .args([
                "cp",
                "test/source/src/large.bin",
                "test/destination/dst/large.bin",
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env(
                "RC_HOST_test",
                format!("http://ACCESS_KEY:SECRET_KEY@{authority}"),
            );
        if use_env {
            command.env("RC_MAX_PARTS", "2");
        } else {
            command
                .env_remove("RC_MAX_PARTS")
                .args(["--max-parts", "2"]);
        }
        let output = command.output().expect("limited multipart copy");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let ranges: Vec<_> = mock
            .requests()
            .iter()
            .filter_map(|request| request.headers.get("x-amz-copy-source-range").cloned())
            .collect();
        let part_size = SIZE.div_ceil(2);
        assert_eq!(
            ranges,
            vec![
                format!("bytes=0-{}", part_size - 1),
                format!("bytes={part_size}-{}", SIZE - 1)
            ]
        );
    }
}

#[test]
fn invalid_multipart_limits_fail_before_any_remote_request() {
    let mock = S3Mock::start(|_| Response::access_denied());
    for value in ["0", "10001", "invalid"] {
        let output = run_rc(
            &mock,
            &[
                "cp",
                "test/source/key",
                "test/destination/key",
                "--max-parts",
                value,
            ],
        );
        assert_eq!(output.status.code(), Some(2));
        let config = tempfile::tempdir().expect("config directory");
        let output = Command::new(rc_binary())
            .args(["alias", "list"])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_MAX_PARTS", value)
            .output()
            .expect("invalid environment limit");
        assert_eq!(output.status.code(), Some(2));
    }
    assert!(mock.requests().is_empty());
}

#[test]
fn upload_rejects_an_impossible_part_limit_before_creating_the_upload() {
    let mock = S3Mock::start(|_| Response::access_denied());
    let source = tempfile::NamedTempFile::new().expect("sparse upload source");
    source
        .as_file()
        .set_len(5 * 1024 * 1024 * 1024 + 1)
        .expect("sparse file length");
    let output = run_rc(
        &mock,
        &[
            "cp",
            source.path().to_str().expect("source path"),
            "test/destination/key",
            "--max-parts",
            "1",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(mock.requests().is_empty());
}

#[test]
fn recursive_large_copy_uses_multipart_and_reports_abort_cleanup() {
    const LARGE_SIZE: u64 = 5 * 1024 * 1024 * 1024 + 1;
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return large_object_list(LARGE_SIZE);
        }
        if request.method == "HEAD" && request.target == "/source/src/large.bin" {
            return Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", LARGE_SIZE.to_string()),
                    ("etag", "\"source-etag\"".to_string()),
                    ("x-amz-meta-owner", "analytics".to_string()),
                ],
                body: String::new(),
            };
        }
        if request.method == "POST"
            && request.target.starts_with("/destination/dst/large.bin?")
            && request.target.contains("uploads")
        {
            return Response::xml(
                "<InitiateMultipartUploadResult>\
                 <Bucket>destination</Bucket><Key>dst/large.bin</Key>\
                 <UploadId>cleanup-upload-id</UploadId>\
                 </InitiateMultipartUploadResult>"
                    .to_string(),
            );
        }
        if request.method == "PUT"
            && request.target.contains("partNumber=1")
            && request.target.contains("uploadId=cleanup-upload-id")
        {
            return Response::access_denied();
        }
        if request.method == "DELETE" && request.target.contains("uploadId=cleanup-upload-id") {
            return Response::empty();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc(
        &mock,
        &[
            "cp",
            "--recursive",
            "--preserve",
            "--retry-attempts",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ],
    );

    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cleanup-upload-id"), "{stderr}");
    assert!(stderr.contains("abort: succeeded"), "{stderr}");
    let requests = mock.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
    let create_request = requests
        .iter()
        .find(|request| request.method == "POST")
        .expect("multipart create request");
    assert_eq!(
        create_request.headers.get("x-amz-meta-owner"),
        Some(&"analytics".to_string())
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "DELETE")
            .count(),
        1
    );
    assert!(
        requests.iter().all(|request| {
            request.method != "GET"
                || is_list_request(request)
                || request.target.contains("list-type=2")
        }),
        "multipart server-side copy must not download the source: {requests:#?}"
    );
}

#[test]
fn recursive_multipart_sigint_aborts_once_and_reports_cancelled_cleanup() {
    const LARGE_SIZE: u64 = 5 * 1024 * 1024 * 1024 + 1;
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return large_object_list(LARGE_SIZE);
        }
        if request.method == "HEAD" && request.target == "/source/src/large.bin" {
            return Response::head_with_etag(LARGE_SIZE as usize, "source-etag");
        }
        if request.method == "POST"
            && request.target.starts_with("/destination/dst/large.bin?")
            && request.target.contains("uploads")
        {
            return Response::xml(
                "<InitiateMultipartUploadResult>\
                 <Bucket>destination</Bucket><Key>dst/large.bin</Key>\
                 <UploadId>cancel-upload-id</UploadId>\
                 </InitiateMultipartUploadResult>"
                    .to_string(),
            );
        }
        if request.method == "PUT"
            && request.target.contains("partNumber=1")
            && request.target.contains("uploadId=cancel-upload-id")
        {
            thread::sleep(Duration::from_millis(500));
            return Response::xml(
                "<CopyPartResult><ETag>\"part-etag\"</ETag></CopyPartResult>".to_string(),
            );
        }
        if request.method == "DELETE" && request.target.contains("uploadId=cancel-upload-id") {
            return Response::empty();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });
    let config_dir = tempfile::tempdir().expect("create config directory");
    let authority = mock
        .endpoint
        .strip_prefix("http://")
        .expect("mock endpoint has scheme");
    let alias = format!("http://ACCESS_KEY:SECRET_KEY@{authority}");
    let mut command = Command::new(rc_binary());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RC_HOST_") {
            command.env_remove(key);
        }
    }
    let child = command
        .args([
            "cp",
            "--recursive",
            "--concurrency",
            "1",
            "test/source/src/",
            "test/destination/dst/",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_test", alias)
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rc command");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !mock.requests().iter().any(|request| {
        request.method == "PUT"
            && request.target.contains("partNumber=1")
            && request.target.contains("uploadId=cancel-upload-id")
    }) {
        assert!(
            Instant::now() < deadline,
            "multipart part request did not start: {:#?}",
            mock.requests()
        );
        thread::sleep(Duration::from_millis(5));
    }
    let signal_status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send SIGINT");
    assert!(signal_status.success());

    let output = child
        .wait_with_output()
        .expect("wait for interrupted command");
    assert_eq!(
        output.status.code(),
        Some(130),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("0 failed"), "{stdout}");
    assert!(stdout.contains("1 cancelled"), "{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cancel-upload-id"), "{stderr}");
    assert!(stderr.contains("abort: succeeded"), "{stderr}");
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| {
                request.method == "DELETE" && request.target.contains("cancel-upload-id")
            })
            .count(),
        1
    );
}

#[test]
fn cross_alias_recursive_dry_run_plans_without_server_side_copy() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return one_object_list();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--recursive",
            "--overwrite=true",
            "--dry-run",
            "--concurrency",
            "1",
            "alpha/source/src/",
            "beta/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Would copy: alpha/source/src/a.txt -> beta/destination/dst/a.txt"));
    assert!(
        mock.requests()
            .iter()
            .all(|request| request.method == "GET" && request.target.contains("list-type=2")),
        "dry-run must only list the source: {:#?}",
        mock.requests()
    );
}

#[test]
fn cross_alias_copy_downloads_then_uploads_without_copy_source() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"dest-etag\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--overwrite=true",
            "alpha/source/a.txt",
            "beta/destination/b.txt",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    assert!(
        requests.iter().any(|request| {
            request.method == "GET" && request.target.starts_with("/source/a.txt")
        }),
        "cross-alias copy should download the source: {requests:#?}"
    );
    assert!(
        requests.iter().any(is_upload_request),
        "cross-alias copy should upload to the destination: {requests:#?}"
    );
    assert!(
        requests.iter().all(|request| !is_copy_request(request)),
        "cross-alias copy must not use CopyObject: {requests:#?}"
    );
}

#[test]
fn cross_alias_copy_allows_metadata_replace_and_records_source_identity() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            return Response::head_with_etag(5, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"dest-etag\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--overwrite=true",
            "--metadata-directive",
            "replace",
            "--metadata",
            "owner=analytics",
            "alpha/source/a.txt",
            "beta/destination/b.txt",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    let upload = requests
        .iter()
        .find(|request| {
            is_upload_request(request) && request.target.starts_with("/destination/b.txt")
        })
        .expect("cross-alias replace should upload the destination");
    assert_eq!(
        upload.headers.get("x-amz-meta-owner"),
        Some(&"analytics".to_string())
    );
    assert_eq!(
        upload.headers.get("x-amz-meta-rc-source-etag"),
        Some(&"source-etag".to_string())
    );
    assert!(
        requests.iter().all(|request| !is_copy_request(request)),
        "cross-alias replace must not use CopyObject: {requests:#?}"
    );
}

#[test]
fn cross_alias_copy_rejects_same_size_source_replacement_after_download() {
    let source_head_calls = Arc::new(AtomicUsize::new(0));
    let source_head_calls_for_handler = Arc::clone(&source_head_calls);
    let mock = S3Mock::start(move |request| {
        if request.method == "HEAD" && request.target == "/source/a.txt" {
            let call = source_head_calls_for_handler.fetch_add(1, Ordering::SeqCst);
            return if call < 2 {
                Response::head_with_etag(5, "source-etag")
            } else {
                Response::head_with_etag(5, "replacement-etag")
            };
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--overwrite=true",
            "alpha/source/a.txt",
            "beta/destination/b.txt",
        ],
    );

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Source changed after copy planning"),
        "stderr: {stderr}\nrequests: {:?}",
        mock.requests()
    );
    assert_eq!(source_head_calls.load(Ordering::SeqCst), 3);
    assert!(
        mock.requests()
            .iter()
            .all(|request| !is_upload_request(request)),
        "source replacement must be detected before upload: {:?}",
        mock.requests()
    );
}

#[test]
fn cross_alias_recursive_copy_downloads_then_uploads_without_copy_source() {
    let mock = S3Mock::start(|request| {
        if is_list_request(request) {
            return one_object_list();
        }
        if request.method == "HEAD" && request.target.starts_with("/source/src/a.txt") {
            return Response::head_with_etag(1, "source-etag");
        }
        if request.method == "GET" && request.target.starts_with("/source/src/a.txt") {
            return object_get_result("h");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/dst/a.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"dest-etag\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--recursive",
            "--overwrite=true",
            "--concurrency",
            "1",
            "alpha/source/src/",
            "beta/destination/dst/",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    assert!(
        requests.iter().any(is_list_request),
        "recursive copy should list the source: {requests:#?}"
    );
    assert!(
        requests.iter().any(|request| {
            request.method == "GET" && request.target.starts_with("/source/src/a.txt")
        }),
        "recursive cross-alias copy should download the source: {requests:#?}"
    );
    assert!(
        requests.iter().any(is_upload_request),
        "recursive cross-alias copy should upload to the destination: {requests:#?}"
    );
    assert!(
        requests.iter().all(|request| !is_copy_request(request)),
        "recursive cross-alias copy must not use CopyObject: {requests:#?}"
    );
}

#[test]
fn cross_alias_copy_forwards_source_user_metadata_on_upload() {
    let mock = S3Mock::start(|request| {
        if request.method == "HEAD" && request.target.starts_with("/source/a.txt") {
            return Response {
                status: "200 OK",
                headers: vec![
                    ("content-length", "5".to_string()),
                    ("etag", "\"source-etag\"".to_string()),
                    ("content-type", "text/plain".to_string()),
                    ("x-amz-meta-owner", "storage".to_string()),
                ],
                body: String::new(),
            };
        }
        if request.method == "GET" && request.target.starts_with("/source/a.txt") {
            return object_get_result("hello");
        }
        if is_upload_request(request) && request.target.starts_with("/destination/b.txt") {
            return Response {
                status: "200 OK",
                headers: vec![("etag", "\"dest-etag\"".to_string())],
                body: String::new(),
            };
        }
        if request.method == "HEAD" && request.target.starts_with("/destination/") {
            return missing_object();
        }
        Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        }
    });

    let output = run_rc_with_hosts(
        &mock,
        &[("alpha", ""), ("beta", "")],
        &[
            "cp",
            "--overwrite=true",
            "alpha/source/a.txt",
            "beta/destination/b.txt",
        ],
    );

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let requests = mock.requests();
    let upload = requests
        .iter()
        .find(|request| is_upload_request(request))
        .expect("cross-alias copy should upload");
    assert_eq!(
        upload.headers.get("x-amz-meta-owner").map(String::as_str),
        Some("storage"),
        "upload should preserve source user metadata: {requests:#?}"
    );
    assert!(
        requests.iter().all(|request| !is_copy_request(request)),
        "cross-alias copy must not use CopyObject: {requests:#?}"
    );
}

/// One byte more than the largest input that `rc pipe` sends as a single request.
const STREAMED_PIPE_SIZE: usize = 64 * 1024 * 1024 + 1;

fn multipart_mock() -> S3Mock {
    S3Mock::start(|request| match request.method.as_str() {
        "POST" if request.target.contains("uploads") => Response::xml(
            "<InitiateMultipartUploadResult><Bucket>destination</Bucket><Key>pipe.bin</Key>\
             <UploadId>upload-id</UploadId></InitiateMultipartUploadResult>"
                .to_string(),
        ),
        "PUT" if request.target.contains("uploadId=upload-id") => Response {
            status: "200 OK",
            headers: vec![("etag", "\"part\"".to_string())],
            body: String::new(),
        },
        "POST" if request.target.contains("uploadId=upload-id") => Response::xml(
            "<CompleteMultipartUploadResult><Bucket>destination</Bucket><Key>pipe.bin</Key>\
             <ETag>&quot;final-2&quot;</ETag></CompleteMultipartUploadResult>"
                .to_string(),
        ),
        "DELETE" if request.target.contains("uploadId=upload-id") => Response {
            status: "204 No Content",
            headers: vec![("content-length", "0".to_string())],
            body: String::new(),
        },
        _ => Response {
            status: "500 Internal Server Error",
            headers: Vec::new(),
            body: "<Error><Code>UnexpectedRequest</Code></Error>".to_string(),
        },
    })
}

#[test]
fn pipe_streams_large_input_as_multipart_parts() {
    let mock = multipart_mock();
    let output = run_rc_with_stdin(
        &mock,
        &["pipe", "test/destination/pipe.bin", "--json"],
        &vec![b'x'; STREAMED_PIPE_SIZE],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}\nrequests: {:#?}",
        String::from_utf8_lossy(&output.stderr),
        mock.requests()
    );
    let result: serde_json::Value = serde_json::from_str(&stdout).expect("pipe JSON output");
    assert_eq!(result["size_bytes"], STREAMED_PIPE_SIZE);
    assert_eq!(result["etag"], "final-2");
    let parts = mock
        .requests()
        .iter()
        .filter(|request| request.method == "PUT")
        .count();
    assert_eq!(parts, 2);
}

#[test]
fn pipe_beyond_the_part_limit_fails_and_aborts() {
    let mock = multipart_mock();
    let output = run_rc_with_stdin(
        &mock,
        &["--max-parts", "1", "pipe", "test/destination/pipe.bin"],
        &vec![b'x'; STREAMED_PIPE_SIZE],
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("larger than 1 parts"), "stderr: {stderr}");
    let requests = mock.requests();
    assert_eq!(
        requests.last().map(|request| request.method.as_str()),
        Some("DELETE"),
        "{requests:#?}"
    );
}
