//! App-only OAuth. Neither upstream bodies nor URLs appear in errors.
use crate::{member_config, network};
use reqwest::{Client, Response};
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Credentials {
    client_id: String,
    client_secret: String,
    contact: String,
}

pub(super) struct Api {
    client: Client,
    config_path: String,
    credentials: Option<Credentials>,
    token: Option<(String, Instant)>,
    resume: Option<Instant>,
    #[cfg(test)]
    mock: String,
}

impl Credentials {
    fn load(path: &str) -> Option<Self> {
        let credentials: Credentials = member_config::load(path)?;
        if !super::identifier(&credentials.client_id, 128)
            || !super::identifier(&credentials.contact, 20)
            || credentials.client_secret.is_empty()
            || credentials.client_secret.len() > 512
            || !credentials
                .client_secret
                .bytes()
                .all(|b| b.is_ascii_graphic())
        {
            return None;
        }
        Some(credentials)
    }
    fn agent(&self) -> String {
        format!(
            "linux:stratum-workspace-{}:v{} (by /u/{})",
            self.client_id,
            env!("CARGO_PKG_VERSION"),
            self.contact
        )
    }
}

impl Api {
    pub(super) fn new(path: &str) -> Option<Self> {
        Some(Self {
            client: network::client(true).ok()?,
            config_path: path.into(),
            credentials: None,
            token: None,
            resume: None,
            #[cfg(test)]
            mock: String::new(),
        })
    }

    fn origin(&self, oauth: bool) -> &str {
        #[cfg(test)]
        if !self.mock.is_empty() {
            return &self.mock;
        }
        if oauth {
            "https://oauth.reddit.com"
        } else {
            "https://www.reddit.com"
        }
    }
    // Called under the shared lock. Keep the cooldown even across withdrawal.
    pub(super) fn refresh(&mut self) -> bool {
        let current = Credentials::load(&self.config_path);
        if current != self.credentials {
            self.token = None;
            self.credentials = current;
        }
        self.credentials.is_some()
    }
    fn throttle(&mut self, response: &Response) -> Result<(), &'static str> {
        let number = |name: &str| {
            response
                .headers()
                .get(name)?
                .to_str()
                .ok()?
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.)
        };
        let limited = response.status().as_u16() == 429;
        if limited || number("x-ratelimit-remaining").is_some_and(|n| n < 1.) {
            let delay = number("retry-after")
                .or_else(|| number("x-ratelimit-reset"))
                .unwrap_or(60.);
            self.resume =
                Some(Instant::now() + Duration::from_secs(delay.ceil().clamp(1., 86400.) as u64));
        }
        if limited {
            return Err("Reddit rate limit reached. Wait before retrying");
        }
        Ok(())
    }
    pub(super) async fn get(
        &mut self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, &'static str> {
        self.refresh();
        let credentials = self
            .credentials
            .as_ref()
            .ok_or("Approved member Reddit credentials required")?;
        let agent = credentials.agent();
        if self.resume.is_some_and(|t| t > Instant::now()) {
            return Err("Reddit rate limit active");
        }
        if self
            .token
            .as_ref()
            .is_none_or(|(_, expiry)| *expiry <= Instant::now())
        {
            let response = self
                .client
                .post(format!("{}/api/v1/access_token", self.origin(false)))
                .header("User-Agent", &agent)
                .basic_auth(&credentials.client_id, Some(&credentials.client_secret))
                .form(&[("grant_type", "client_credentials")])
                .send()
                .await
                .map_err(|_| "OAuth service unavailable")?;
            self.throttle(&response)?;
            if self.resume.is_some_and(|t| t > Instant::now()) {
                return Err("Reddit rate limit active");
            }
            let body: Value = serde_json::from_slice(&network::read(response).await?)
                .map_err(|_| "Invalid OAuth reply")?;
            let token = body["access_token"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or("Missing OAuth token")?;
            let ttl = body["expires_in"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or("Missing token lifetime")?;
            self.token = Some((
                token.into(),
                Instant::now() + Duration::from_secs(ttl.min(3600).saturating_sub(30)),
            ));
            // OAuth can be slow. Recheck before issuing the actual read.
            self.refresh();
        }
        let token = &self
            .token
            .as_ref()
            .ok_or("Reddit credentials changed. Retry the request")?
            .0;
        let response = self
            .client
            .get(format!("{}{path}", self.origin(true)))
            .query(params)
            .query(&[("raw_json", "1")])
            .header("User-Agent", &agent)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| "Reddit request failed")?;
        if response.status().as_u16() == 401 {
            self.token = None;
        }
        self.throttle(&response)?;
        serde_json::from_slice(&network::read(response).await?).map_err(|_| "Invalid Reddit reply")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reddit::{Browse, Explain, Post, Reddit, Search, User};
    use rmcp::{handler::server::wrapper::Parameters, model::CallToolResult};
    use serde_json::json;
    use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};
    use tokio::sync::Mutex;
    use wiremock::{
        matchers::{body_string, header, method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    fn result(reply: CallToolResult) -> Value {
        let doc = json!(reply);
        serde_json::from_str(doc["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    async fn fixture() -> (MockServer, Reddit, tempfile::TempDir) {
        let server = MockServer::start().await;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("reddit.json");
        fs::write(
            &file,
            r#"{"client_id":"client","client_secret":"secret","contact":"owner"}"#,
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Credentials::load(file.to_str().unwrap()).is_none());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(Credentials::load(link.to_str().unwrap()).is_none());
        let mut api = Api::new(file.to_str().unwrap()).unwrap();
        api.client = network::client(false).unwrap();
        api.mock = server.uri();
        Mock::given(method("POST"))
            .and(path("/api/v1/access_token"))
            .and(header("authorization", "Basic Y2xpZW50OnNlY3JldA=="))
            .and(body_string("grant_type=client_credentials"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token":"synthetic","expires_in":3600})),
            )
            .expect(1)
            .mount(&server)
            .await;
        (
            server,
            Reddit {
                api: Some(Arc::new(Mutex::new(api))),
                tool_router: Reddit::tool_router(),
            },
            tmp,
        )
    }

    fn read(route: &str) -> wiremock::MockBuilder {
        Mock::given(method("GET"))
            .and(path(route))
            .and(header("authorization", "Bearer synthetic"))
            .and(query_param("raw_json", "1"))
    }
    fn ok(data: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(data)
    }

    #[tokio::test]
    async fn approved_reads_share_one_token_and_filter_fields() {
        let (server, tool, _tmp) = fixture().await;
        let post = json!({"kind":"t3","data":{"id":"abc","title":"Example","subreddit":"demo","author":"not needed","other":"private"}});
        let list = json!({"data":{"children":[post,post]}});
        read("/r/demo/top")
            .and(query_param("t", "week"))
            .respond_with(ok(list.clone()))
            .expect(1)
            .mount(&server)
            .await;
        let r = result(
            tool.browse_subreddit(Parameters(Browse {
                subreddit: "demo".into(),
                sort: Some("top".into()),
                time_filter: Some("week".into()),
                limit: Some(1),
            }))
            .await
            .unwrap(),
        );
        assert_eq!(r["posts"].as_array().unwrap().len(), 1);
        assert!(r["posts"][0]["author"].is_null() && r["posts"][0]["other"].is_null());
        read("/r/demo/search")
            .and(query_param("q", "a & b"))
            .and(query_param("restrict_sr", "on"))
            .respond_with(ok(list.clone()))
            .expect(1)
            .mount(&server)
            .await;
        let r = result(
            tool.search_reddit(Parameters(Search {
                query: "a & b".into(),
                subreddit: Some("demo".into()),
                sort: None,
                time_filter: None,
                limit: None,
            }))
            .await
            .unwrap(),
        );
        assert_eq!(r["posts"][0]["title"], "Example");
        let child = json!({"kind":"t1","data":{"body":"reply"}});
        let comments = json!({"data":{"children":[{"kind":"t1","data":{"body":"first","replies":{"data":{"children":[child]}}}}]}});
        read("/comments/abc")
            .respond_with(ok(json!([list, comments])))
            .expect(1)
            .mount(&server)
            .await;
        let r = result(
            tool.get_post_details(Parameters(Post {
                url: "https://www.reddit.com/r/demo/comments/abc/example/?extra=ignored".into(),
                comment_sort: None,
                comment_depth: None,
                limit: None,
            }))
            .await
            .unwrap(),
        );
        assert_eq!(r["comments"][1]["depth"], 1);
        assert_eq!(r["comments"][1]["body"], "reply");
        read("/user/sample/about")
            .respond_with(ok(json!({"data":{"link_karma":7}})))
            .expect(1)
            .mount(&server)
            .await;
        read("/user/sample/submitted")
            .respond_with(ok(list))
            .expect(1)
            .mount(&server)
            .await;
        let r = result(
            tool.user_analysis(Parameters(User {
                username: "sample".into(),
                include_top_posts: Some(false),
                include_subreddit_breakdown: Some(true),
            }))
            .await
            .unwrap(),
        );
        assert_eq!(r["link_karma"], 7);
        assert_eq!(r["subreddit_counts"]["demo"], 2);
        assert!(r["top_posts"].is_null());
        read("/r/demo/about")
            .respond_with(ok(json!({"data":{"public_description":"sample"}})))
            .expect(1)
            .mount(&server)
            .await;
        let r = result(
            tool.reddit_explain(Parameters(Explain {
                term: "r/demo".into(),
            }))
            .await
            .unwrap(),
        );
        assert_eq!(r["description"], "sample");
        for request in server.received_requests().await.unwrap() {
            assert!(request.headers["user-agent"]
                .to_str()
                .unwrap()
                .ends_with("(by /u/owner)"));
            assert!(!request.url.as_str().contains("secret"));
        }
    }

    #[tokio::test]
    async fn rotation_and_withdrawal_apply_to_all_clones() {
        let (server, tool, tmp) = fixture().await;
        let file = tmp.path().join("reddit.json");
        let other = tool.clone();
        let staged = tmp.path().join("next");
        fs::rename(&file, &staged).unwrap();
        assert_eq!(
            result(tool.health_check().await.unwrap())["configured"],
            false
        );
        fs::rename(&staged, &file).unwrap();
        read("/demo")
            .respond_with(ok(json!({})))
            .expect(2)
            .mount(&server)
            .await;
        tool.get("/demo", &[]).await.unwrap();
        other.get("/demo", &[]).await.unwrap();
        fs::write(
            &staged,
            r#"{"client_id":"client","client_secret":"new","contact":"owner"}"#,
        )
        .unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&staged, &file).unwrap();
        Mock::given(method("POST"))
            .and(header("authorization", "Basic Y2xpZW50Om5ldw=="))
            .respond_with(ok(json!({"access_token":"replacement","expires_in":3600})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer replacement"))
            .respond_with(ok(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        other.get("/demo", &[]).await.unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(tool.get("/demo", &[]).await.is_err());
        fs::remove_file(file).unwrap();
        assert!(other.get("/demo", &[]).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
        assert!(tool.api.as_ref().unwrap().lock().await.token.is_none());
    }

    #[tokio::test]
    async fn withdrawal_during_oauth_stops_the_read() {
        let (server, tool, tmp) = fixture().await;
        server.reset().await;
        let file = tmp.path().join("reddit.json");
        Mock::given(method("POST"))
            .respond_with(move |_: &wiremock::Request| {
                fs::remove_file(&file).unwrap();
                ok(json!({"access_token":"unused","expires_in":3600}))
            })
            .expect(1)
            .mount(&server)
            .await;
        assert!(tool
            .get("/demo", &[])
            .await
            .unwrap_err()
            .message
            .contains("changed"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn refusal_does_not_echo_body_or_retry() {
        let (server, tool, tmp) = fixture().await;
        read("/r/demo/about")
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("Retry-After", "30")
                    .set_body_string("sensitive echo"),
            )
            .expect(1)
            .mount(&server)
            .await;
        for expected in ["rate limit reached", "rate limit active"] {
            let error = tool
                .reddit_explain(Parameters(Explain {
                    term: "r/demo".into(),
                }))
                .await
                .unwrap_err();
            assert!(error.message.contains(expected));
            assert!(!error.message.contains("sensitive"));
            fs::write(
                tmp.path().join("reddit.json"),
                r#"{"client_id":"client","client_secret":"rotated","contact":"owner"}"#,
            )
            .unwrap();
        }
    }
}
