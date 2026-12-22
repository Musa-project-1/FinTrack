use reqwest::{redirect::Policy, Client};
use serde_json::{json, Value};
use std::{env, time::Duration};
use url::Url;

pub const DEFAULT_ORIGIN: &str = "https://finkas.vercel.app";
const COMPILE_TIME_ORIGIN: Option<&str> = option_env!("FINKAS_API_BASE_URL");
const ENDPOINTS: [&str; 6] = [
    "/api/data",
    "/api/login",
    "/api/login-google",
    "/api/create-group",
    "/api/verify-group-pin",
    "/api/logout",
];

pub struct ApiProxy {
    client: Client,
    base: Url,
}

#[derive(Debug, PartialEq)]
pub enum ApiResponse {
    Http(Value),
    TransportError,
}

fn parse_origin(raw: &str) -> Result<Url, &'static str> {
    const INVALID: &str = "Invalid FINKAS_API_BASE_URL origin";
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    let local = cfg!(any(debug_assertions, test))
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    if (url.scheme() != "https" && !local)
        || raw.strip_suffix('/').unwrap_or(raw) != url.origin().ascii_serialization()
    {
        return Err(INVALID);
    }
    Ok(url)
}

impl ApiProxy {
    pub fn from_env() -> Result<Self, String> {
        Self::from_origins(env::var("FINKAS_API_BASE_URL"), COMPILE_TIME_ORIGIN)
    }

    #[cfg(test)]
    pub(crate) fn for_test(raw: &str) -> Result<Self, String> {
        Self::new(raw)
    }

    fn from_origins(
        runtime: Result<String, env::VarError>,
        compile_time: Option<&str>,
    ) -> Result<Self, String> {
        let raw = match runtime.as_deref() {
            Ok(raw) => raw,
            Err(env::VarError::NotPresent) => compile_time
                .filter(|origin| !origin.is_empty())
                .unwrap_or(DEFAULT_ORIGIN),
            Err(_) => return Err("Invalid FINKAS_API_BASE_URL".into()),
        };
        Self::new(raw)
    }

    fn new(raw: &str) -> Result<Self, String> {
        Self::with_base(parse_origin(raw)?)
    }

    #[cfg(feature = "test-support")]
    pub fn loopback_for_test(port: u16) -> Result<Self, String> {
        Self::with_base(Url::parse(&format!("http://127.0.0.1:{port}")).unwrap())
    }

    fn with_base(base: Url) -> Result<Self, String> {
        // Never forward session-bearing POSTs to redirect targets.
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client, base })
    }

    pub fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    pub fn public_origin(&self) -> String {
        if self.base.scheme() == "https" {
            self.origin()
        } else {
            DEFAULT_ORIGIN.to_owned()
        }
    }

    pub async fn post(&self, endpoint: &str, body: &Value) -> Result<ApiResponse, &'static str> {
        if !ENDPOINTS.contains(&endpoint) {
            return Err("Invalid API endpoint");
        }
        let mut url = self.base.clone();
        url.set_path(endpoint);
        let Ok(response) = self.client.post(url).json(body).send().await else {
            return Ok(ApiResponse::TransportError);
        };
        let status = response.status().as_u16();
        let mut body = match response.json::<Value>().await {
            Ok(value @ Value::Object(_)) => value,
            Ok(Value::Array(items)) => Value::Object(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i.to_string(), v))
                    .collect(),
            ),
            _ => {
                json!({"status":false, "message":format!("Respons server tidak valid ({status}).")})
            }
        };
        body["httpStatus"] = status.into();
        Ok(ApiResponse::Http(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn origin_precedence_and_validation() {
        let resolve = |runtime: Option<&str>, compiled| {
            ApiProxy::from_origins(
                runtime.map(str::to_owned).ok_or(env::VarError::NotPresent),
                compiled,
            )
            .map(|api| api.origin())
        };
        let compiled = Some("https://build.example");
        let runtime = "https://runtime.example";
        assert_eq!(resolve(Some(runtime), compiled).unwrap(), runtime);
        assert_eq!(resolve(None, compiled).unwrap(), "https://build.example");
        assert_eq!(resolve(None, Some("")).unwrap(), DEFAULT_ORIGIN);
        assert_eq!(resolve(None, None).unwrap(), DEFAULT_ORIGIN);
        assert!(resolve(Some(""), compiled).is_err());
        assert!(resolve(Some("https://bad.example/api"), compiled).is_err());
        assert!(resolve(None, Some("invalid")).is_err());
    }

    #[test]
    fn origins_are_bare_and_local_http_is_exact() {
        for raw in [
            DEFAULT_ORIGIN,
            "https://example.org:9443/",
            "http://localhost:4173",
            "http://127.0.0.1",
        ] {
            assert!(parse_origin(raw).is_ok(), "{raw}");
        }
        for raw in [
            "http://example.org",
            "http://localhost.evil",
            "http://127.1",
            "https://x/..",
            "https://a@b",
            "https://x/api",
            "https://x?",
            "https://x#",
            "file:///tmp",
            "https://x\n",
        ] {
            assert!(parse_origin(raw).is_err(), "{raw}");
        }
    }

    #[tokio::test]
    async fn only_exact_endpoints_reach_transport() {
        let api = ApiProxy::new("http://127.0.0.1:0").unwrap();
        for path in [
            "/api/data?",
            "/api/data#x",
            "/api/data/..",
            "/api/%64ata",
            "//api/data",
            "/api/login/",
            "https://finkas.vercel.app/api/login",
            "/api/admin",
            "/api/logout\n",
        ] {
            assert!(api.post(path, &json!({})).await.is_err(), "{path}");
        }
        for path in ENDPOINTS {
            assert_eq!(
                api.post(path, &json!({})).await,
                Ok(ApiResponse::TransportError)
            );
        }
    }

    #[tokio::test]
    async fn http_errors_are_reachable_and_redirects_are_not_followed() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = ApiProxy::new(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            for (status, body) in [
                (
                    "403 Forbidden",
                    r#"{"status":false,"data":{"x":2},"httpStatus":1}"#,
                ),
                ("307 Temporary Redirect", "<html>"),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut headers).unwrap() > 0);
                }
                let headers = headers.to_lowercase();
                assert!(headers.starts_with("post /api/data http/1.1"));
                assert!(headers.contains("content-type: application/json"));
                assert!(!headers.contains("origin:") && !headers.contains("sec-fetch-site:"));
                let mut data = [0; 7];
                reader.read_exact(&mut data).unwrap();
                assert_eq!(&data, br#"{"a":1}"#);
                write!(socket, "HTTP/1.1 {status}\r\nLocation: /api/other\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        for expected in [
            json!({"status":false,"httpStatus":403,"data":{"x":2}}),
            json!({"status":false,"httpStatus":307,"message":"Respons server tidak valid (307)."}),
        ] {
            assert_eq!(
                api.post("/api/data", &json!({"a":1})).await.unwrap(),
                ApiResponse::Http(expected)
            );
        }
        worker.join().unwrap();
    }
}
