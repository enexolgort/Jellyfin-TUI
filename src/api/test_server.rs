//! A tiny mock HTTP/1.1 server for API tests (test builds only).
//!
//! It binds `127.0.0.1:0`, answers each request with a canned [`Route`] chosen
//! by method + path (query string ignored for matching), and records every
//! request it receives so tests can assert on what the client actually sent.
//! Unmatched requests get `404 Not Found`. Each connection serves one request
//! and is then closed (`Connection: close`).
//!
//! ```ignore
//! use crate::api::test_server::{Route, TestServer};
//!
//! let server = TestServer::start(vec![
//!     Route::json("GET", "/UserItems/Resume", include_str!("../../tests/fixtures/library_resume.json")),
//!     Route::status("POST", "/Sessions/Logout", 204),
//! ])
//! .await;
//! let client = Client::new(&server.url(), "dev").unwrap().with_token("tok");
//! // ... call the client ...
//! let req = server.single_request();
//! assert_eq!(req.method, "GET");
//! assert_eq!(req.query_param("userId"), Some("u1"));
//! assert!(req.header("authorization").unwrap().contains(r#"Token="tok""#));
//! ```
//!
//! The server task is aborted when the [`TestServer`] is dropped.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// A canned response for one method + path.
#[derive(Debug, Clone)]
pub struct Route {
    /// HTTP method, e.g. `"GET"` (compared case-insensitively).
    pub method: String,
    /// Absolute request path without query, e.g. `"/Items/Latest"`.
    pub path: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Route {
    /// `200 OK` with a JSON body.
    pub fn json(method: &str, path: &str, body: &str) -> Self {
        Self {
            method: method.to_ascii_uppercase(),
            path: path.to_string(),
            status: 200,
            content_type: "application/json; charset=utf-8".into(),
            body: body.as_bytes().to_vec(),
        }
    }

    /// An empty response with the given status (e.g. 204, 401, 500).
    pub fn status(method: &str, path: &str, status: u16) -> Self {
        Self {
            status,
            body: Vec::new(),
            ..Self::json(method, path, "")
        }
    }

    /// `200 OK` with a binary body, e.g. an image.
    #[allow(dead_code)]
    pub fn bytes(method: &str, path: &str, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            content_type: content_type.into(),
            body,
            ..Self::json(method, path, "")
        }
    }

    /// Override the status of this route (keeps the body).
    #[allow(dead_code)]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}

/// One request as received by the server.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct RecordedRequest {
    /// Upper-case method, e.g. `"POST"`.
    pub method: String,
    /// Percent-decoded path without query, e.g. `"/UserPlayedItems/abc"`.
    pub path: String,
    /// Percent-decoded query pairs, in order.
    pub query: Vec<(String, String)>,
    /// Headers with lower-cased names, in order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[allow(dead_code)]
impl RecordedRequest {
    /// First value of a query parameter (name is case-sensitive).
    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// First value of a header (name is case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The body parsed as JSON (panics if it is not JSON).
    pub fn body_json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("request body is not JSON")
    }
}

/// A running mock server. See the module docs.
pub struct TestServer {
    base: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl TestServer {
    /// Bind an ephemeral local port and start serving `routes`.
    pub async fn start(routes: Vec<Route>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("test server address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let routes = Arc::new(routes);
        let recorded = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let routes = Arc::clone(&routes);
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let _ = handle(stream, &routes, &recorded).await;
                });
            }
        });
        Self {
            base: format!("http://{addr}/"),
            requests,
            task,
        }
    }

    /// Base URL ending in `/`, e.g. `http://127.0.0.1:41234/`.
    pub fn url(&self) -> String {
        self.base.clone()
    }

    /// All requests received so far, in arrival order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// The only request received; panics if there were zero or several.
    pub fn single_request(&self) -> RecordedRequest {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "expected exactly one request");
        requests.into_iter().next().unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

const MAX_HEAD: usize = 64 * 1024;

async fn handle(
    mut stream: TcpStream,
    routes: &[Route],
    recorded: &Mutex<Vec<RecordedRequest>>,
) -> std::io::Result<()> {
    // Read until the end of the header block.
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEAD {
            return Ok(());
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    let method = request_line.next().unwrap_or_default().to_ascii_uppercase();
    let target = request_line.next().unwrap_or("/").to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();

    let content_length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_length {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    let parsed = url::Url::parse(&format!("http://localhost{target}"))
        .unwrap_or_else(|_| url::Url::parse("http://localhost/").unwrap());
    let path = percent_decode(parsed.path());
    let query = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let route = routes
        .iter()
        .find(|r| r.method.eq_ignore_ascii_case(&method) && r.path == path);

    recorded.lock().unwrap().push(RecordedRequest {
        method,
        path,
        query,
        headers,
        body,
    });

    let (status, content_type, body) = match route {
        Some(r) => (r.status, r.content_type.as_str(), r.body.as_slice()),
        None => (404, "text/plain", b"no route".as_slice()),
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len(),
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

fn percent_decode(path: &str) -> String {
    url::form_urlencoded::parse(format!("p={}", path.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_routes_and_records_requests() {
        let server = TestServer::start(vec![
            Route::json("GET", "/a b", r#"{"ok":true}"#),
            Route::status("DELETE", "/gone", 401),
        ])
        .await;
        let http = reqwest::Client::new();

        let res = http
            .get(format!("{}a%20b?x=1&y=h%C3%A9", server.url()))
            .header("X-Test", "yes")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), r#"{"ok":true}"#);

        let res = http
            .delete(format!("{}gone", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);

        let res = http
            .post(format!("{}missing", server.url()))
            .json(&serde_json::json!({"k": 1}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 404);

        let reqs = server.requests();
        assert_eq!(reqs.len(), 3);
        assert_eq!(reqs[0].method, "GET");
        assert_eq!(reqs[0].path, "/a b");
        assert_eq!(reqs[0].query_param("y"), Some("hé"));
        assert_eq!(reqs[0].header("x-test"), Some("yes"));
        assert_eq!(reqs[1].method, "DELETE");
        assert_eq!(reqs[2].body_json()["k"], 1);
    }
}
